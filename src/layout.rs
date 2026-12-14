use std::fmt;

/// Unique identifier for a frame within the layout tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameId(pub u64);

static NEXT_FRAME_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl FrameId {
    pub fn new() -> Self {
        Self(NEXT_FRAME_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// A rectangle in logical pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// A rectangle expressed as fractions (0.0..1.0) of a parent area.
///
/// Used to position and size each half of a floating split independently, so
/// the halves can overlap and are not bound by the split line. Fractions are
/// relative to the split's own area, so the geometry survives monitor resizes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Minimum size of a floating half, as a fraction of the split's area.
pub const MIN_FLOAT_SIZE: f32 = 0.1;

impl FloatRect {
    /// The full parent area (0,0 .. 1,1).
    pub fn full() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        }
    }

    /// Normalize `rect` against `area` into fractional coordinates.
    pub fn from_rect(rect: Rect, area: Rect) -> Self {
        let w = area.width.max(1) as f32;
        let h = area.height.max(1) as f32;
        Self {
            x: (rect.x - area.x) as f32 / w,
            y: (rect.y - area.y) as f32 / h,
            width: rect.width as f32 / w,
            height: rect.height as f32 / h,
        }
    }

    /// Scale this fractional rect onto `area`, clamped so it never ends up
    /// empty or fully off-area (guards against monitor resizes).
    pub fn to_rect(self, area: Rect) -> Rect {
        if area.width <= 0 || area.height <= 0 {
            return Rect::new(area.x, area.y, area.width.max(1), area.height.max(1));
        }
        let x = area.x + (area.width as f32 * self.x).round() as i32;
        let y = area.y + (area.height as f32 * self.y).round() as i32;
        let w = (area.width as f32 * self.width).round() as i32;
        let h = (area.height as f32 * self.height).round() as i32;
        let x = x.clamp(area.x, area.x + area.width - 1);
        let y = y.clamp(area.y, area.y + area.height - 1);
        let w = w.clamp(1, area.width).min(area.x + area.width - x).max(1);
        let h = h.clamp(1, area.height).min(area.y + area.height - y).max(1);
        Rect::new(x, y, w, h)
    }
}

/// Orientation of a split.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    Horizontal, // children are side by side (left | right)
    Vertical,   // children are stacked (top / bottom)
}

/// A node in the static tiling tree.
///
/// This is the core Notion concept: the tree is a persistent wireframe.
/// Frames (leaves) exist independently of windows. Splitting creates new
/// frames; closing a frame (when empty) removes it. Windows are placed
/// *into* frames and never alter the tree structure.
#[derive(Debug)]
pub enum SplitNode {
    /// A leaf: a frame that can hold zero or more tabbed windows.
    Leaf(Frame),
    /// An interior node: two children separated by a split.
    Split {
        orientation: Orientation,
        /// Fraction of space given to the first child (0.0..1.0).
        ratio: f32,
        /// When true, the two halves are no longer bound by the split line:
        /// each is placed and sized by its own `FloatRect` and may overlap.
        floating: bool,
        /// Fractional rect of the first child in floating mode.
        float_first: FloatRect,
        /// Fractional rect of the second child in floating mode.
        float_second: FloatRect,
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

/// A frame is a single cell in the tiling grid.
/// It holds zero or more windows as tabs (only one visible at a time).
///
/// Key Notion property: a frame with zero windows is perfectly valid
/// and renders as an empty cell with a border.
#[derive(Debug)]
pub struct Frame {
    /// Unique identifier for this frame.
    pub id: FrameId,
    /// Optional name for winprop targeting (e.g. "browser", "terminal").
    pub name: Option<String>,
    /// Windows in this frame, as (window_id, app_id, title) tracking.
    /// The actual River window proxies are stored in the WM state;
    /// here we just track which windows belong to this frame.
    pub windows: Vec<WindowRef>,
    /// Index of the currently visible tab.
    pub active_tab: usize,
    /// MRU stack of window ids that were focused in this frame.
    /// Most-recently-focused at the back. Used so that when a tab closes,
    /// focus returns to the previously focused tab instead of the next index.
    /// Not serialized; rebuilt at runtime.
    #[allow(dead_code)] // accessed via methods, field is private to module conceptually
    focus_history: Vec<u64>,
}

/// A reference to a window stored in a frame.
#[derive(Debug, Clone)]
pub struct WindowRef {
    /// The River protocol object identifier (as u32 for serialization).
    pub window_id: u64,
    pub app_id: String,
    pub title: String,
}

impl Frame {
    pub fn new() -> Self {
        Self {
            id: FrameId::new(),
            name: None,
            windows: Vec::new(),
            active_tab: 0,
            focus_history: Vec::new(),
        }
    }

    #[allow(dead_code)]
    pub fn named(name: &str) -> Self {
        Self {
            id: FrameId::new(),
            name: Some(name.to_string()),
            windows: Vec::new(),
            active_tab: 0,
            focus_history: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    #[allow(dead_code)]
    pub fn window_count(&self) -> usize {
        self.windows.len()
    }

    /// Get the currently active window reference, if any.
    pub fn active_window(&self) -> Option<&WindowRef> {
        self.windows.get(self.active_tab)
    }

    /// Add a window to this frame. It becomes the active tab.
    pub fn add_window(&mut self, win: WindowRef) {
        let id = win.window_id;
        self.windows.push(win);
        self.active_tab = self.windows.len() - 1;
        self.touch_focus(id);
    }

    /// Add a window without changing the active tab (used during restore).
    pub fn add_window_quiet(&mut self, win: WindowRef) {
        let id = win.window_id;
        self.windows.push(win);
        // Seed history in add order. Restore calls set_active_tab afterwards
        // which will bump the real active tab to the back (most-recent).
        self.focus_history.retain(|x| *x != id);
        self.focus_history.push(id);
    }

    /// Remove a window by id. Returns the removed WindowRef if found.
    /// Picks the next active tab from the focus history (most-recently focused
    /// remaining window in this frame), falling back to clamping the index.
    pub fn remove_window(&mut self, window_id: u64) -> Option<WindowRef> {
        let pos = self.windows.iter().position(|w| w.window_id == window_id)?;
        let removed = self.windows.remove(pos);
        self.focus_history.retain(|id| *id != window_id);

        if self.windows.is_empty() {
            self.active_tab = 0;
            return Some(removed);
        }

        // Was the removed tab the active one? If so, pick from history.
        if pos == self.active_tab {
            if let Some(prev_id) = self.focus_history.last().copied()
                && let Some(idx) = self.windows.iter().position(|w| w.window_id == prev_id)
            {
                self.active_tab = idx;
            } else {
                // No history match — fall back to clamping.
                if self.active_tab >= self.windows.len() {
                    self.active_tab = self.windows.len() - 1;
                }
            }
        } else {
            // Removed a non-active tab; shift active_tab if it was past pos.
            if pos < self.active_tab {
                self.active_tab -= 1;
            }
        }
        Some(removed)
    }

    /// Set the active tab by index and record it in the focus history.
    /// No-op if the index is out of range.
    pub fn set_active_tab(&mut self, idx: usize) {
        if idx >= self.windows.len() {
            return;
        }
        self.active_tab = idx;
        let id = self.windows[idx].window_id;
        self.touch_focus(id);
    }

    /// Move `id` to the back of the focus history (most recent).
    fn touch_focus(&mut self, id: u64) {
        self.focus_history.retain(|x| *x != id);
        self.focus_history.push(id);
    }

    /// Cycle to the next tab.
    pub fn next_tab(&mut self) {
        if !self.windows.is_empty() {
            let next = (self.active_tab + 1) % self.windows.len();
            self.set_active_tab(next);
        }
    }

    /// Cycle to the previous tab.
    pub fn prev_tab(&mut self) {
        if !self.windows.is_empty() {
            let prev = if self.active_tab == 0 {
                self.windows.len() - 1
            } else {
                self.active_tab - 1
            };
            self.set_active_tab(prev);
        }
    }

    pub fn contains_window(&self, window_id: u64) -> bool {
        self.windows.iter().any(|w| w.window_id == window_id)
    }

    /// Replace the window with `window_id` by `win`, keeping its tab position
    /// and its slot in the focus history. Returns the window it displaced.
    pub fn replace_window(&mut self, window_id: u64, win: WindowRef) -> Option<WindowRef> {
        let pos = self.windows.iter().position(|w| w.window_id == window_id)?;
        let new_id = win.window_id;
        let old = std::mem::replace(&mut self.windows[pos], win);
        for id in &mut self.focus_history {
            if *id == window_id {
                *id = new_id;
            }
        }
        Some(old)
    }
}

// ── SplitNode operations ─────────────────────────────────────────────────

impl SplitNode {
    /// Create a single empty frame (the default workspace layout).
    pub fn single_frame() -> Self {
        SplitNode::Leaf(Frame::new())
    }

    /// Create a horizontal split with two empty frames.
    pub fn hsplit(ratio: f32) -> Self {
        SplitNode::split(
            Orientation::Horizontal,
            ratio,
            SplitNode::Leaf(Frame::new()),
            SplitNode::Leaf(Frame::new()),
        )
    }

    /// Create a vertical split with two empty frames.
    pub fn vsplit(ratio: f32) -> Self {
        SplitNode::split(
            Orientation::Vertical,
            ratio,
            SplitNode::Leaf(Frame::new()),
            SplitNode::Leaf(Frame::new()),
        )
    }

    /// Build a (non-floating) split node with default float rects.
    pub(crate) fn split(
        orientation: Orientation,
        ratio: f32,
        first: SplitNode,
        second: SplitNode,
    ) -> Self {
        SplitNode::Split {
            orientation,
            ratio,
            floating: false,
            float_first: FloatRect::full(),
            float_second: FloatRect::full(),
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    /// Split the frame with the given id. The existing frame becomes the
    /// first child; a new empty frame becomes the second child.
    /// Returns the FrameId of the newly created frame.
    pub fn split_frame(
        &mut self,
        target_id: FrameId,
        orientation: Orientation,
        ratio: f32,
    ) -> Option<FrameId> {
        self.split_frame_at(target_id, orientation, ratio, false)
    }

    /// Like [`SplitNode::split_frame`], but `new_first` places the new empty
    /// frame as the *first* child (left/top) instead of the second. The
    /// existing frame keeps its id and windows either way, so nothing that
    /// refers to a frame by id has to be rewritten.
    pub fn split_frame_at(
        &mut self,
        target_id: FrameId,
        orientation: Orientation,
        ratio: f32,
        new_first: bool,
    ) -> Option<FrameId> {
        match self {
            SplitNode::Leaf(frame) => {
                if frame.id == target_id {
                    let new_frame = Frame::new();
                    let new_id = new_frame.id;
                    // Take ownership of the current leaf, replace self with a Split.
                    let old_self = std::mem::replace(self, SplitNode::single_frame());
                    let new_self = SplitNode::Leaf(new_frame);
                    let (first, second) = if new_first {
                        (new_self, old_self)
                    } else {
                        (old_self, new_self)
                    };
                    *self = SplitNode::Split {
                        orientation,
                        ratio,
                        floating: false,
                        float_first: FloatRect::full(),
                        float_second: FloatRect::full(),
                        first: Box::new(first),
                        second: Box::new(second),
                    };
                    Some(new_id)
                } else {
                    None
                }
            }
            SplitNode::Split { first, second, .. } => first
                .split_frame_at(target_id, orientation, ratio, new_first)
                .or_else(|| second.split_frame_at(target_id, orientation, ratio, new_first)),
        }
    }

    /// Remove a frame by id (unsplit). Only works if the frame is empty.
    /// The sibling takes the parent's place.
    /// Returns true if the frame was removed.
    pub fn remove_frame(&mut self, target_id: FrameId) -> bool {
        match self {
            SplitNode::Leaf(_) => false,
            SplitNode::Split { first, second, .. } => {
                // Check if first child is the target leaf
                if let SplitNode::Leaf(frame) = first.as_ref()
                    && frame.id == target_id && frame.is_empty()
                {
                    let sibling = std::mem::replace(second.as_mut(), SplitNode::single_frame());
                    *self = sibling;
                    return true;
                }
                // Check if second child is the target leaf
                if let SplitNode::Leaf(frame) = second.as_ref()
                    && frame.id == target_id && frame.is_empty()
                {
                    let sibling = std::mem::replace(first.as_mut(), SplitNode::single_frame());
                    *self = sibling;
                    return true;
                }
                // Recurse
                first.remove_frame(target_id) || second.remove_frame(target_id)
            }
        }
    }

    /// Find a frame by id, return mutable reference.
    pub fn find_frame_mut(&mut self, target_id: FrameId) -> Option<&mut Frame> {
        match self {
            SplitNode::Leaf(frame) => {
                if frame.id == target_id {
                    Some(frame)
                } else {
                    None
                }
            }
            SplitNode::Split { first, second, .. } => first
                .find_frame_mut(target_id)
                .or_else(|| second.find_frame_mut(target_id)),
        }
    }

    /// Find a frame by id, return immutable reference.
    pub fn find_frame(&self, target_id: FrameId) -> Option<&Frame> {
        match self {
            SplitNode::Leaf(frame) => {
                if frame.id == target_id {
                    Some(frame)
                } else {
                    None
                }
            }
            SplitNode::Split { first, second, .. } => first
                .find_frame(target_id)
                .or_else(|| second.find_frame(target_id)),
        }
    }

    /// Find the frame containing a specific window.
    pub fn find_frame_with_window(&self, window_id: u64) -> Option<FrameId> {
        match self {
            SplitNode::Leaf(frame) => {
                if frame.contains_window(window_id) {
                    Some(frame.id)
                } else {
                    None
                }
            }
            SplitNode::Split { first, second, .. } => first
                .find_frame_with_window(window_id)
                .or_else(|| second.find_frame_with_window(window_id)),
        }
    }

    /// Find a frame by name (for winprop targeting).
    #[allow(dead_code)]
    pub fn find_frame_by_name(&self, name: &str) -> Option<FrameId> {
        match self {
            SplitNode::Leaf(frame) => {
                if frame.name.as_deref() == Some(name) {
                    Some(frame.id)
                } else {
                    None
                }
            }
            SplitNode::Split { first, second, .. } => first
                .find_frame_by_name(name)
                .or_else(|| second.find_frame_by_name(name)),
        }
    }

    /// Get the id of the first leaf frame (leftmost/topmost).
    pub fn first_frame_id(&self) -> FrameId {
        match self {
            SplitNode::Leaf(frame) => frame.id,
            SplitNode::Split { first, .. } => first.first_frame_id(),
        }
    }

    /// Calculate geometry for all frames given the available area.
    /// Returns a list of (FrameId, Rect) for each leaf.
    pub fn calculate_layout(&self, area: Rect, gap: i32) -> Vec<(FrameId, Rect)> {
        let mut result = Vec::new();
        self.layout_recursive(area, gap, &mut result);
        result
    }

    fn layout_recursive(&self, area: Rect, gap: i32, out: &mut Vec<(FrameId, Rect)>) {
        match self {
            SplitNode::Leaf(frame) => {
                out.push((frame.id, area));
            }
            SplitNode::Split {
                orientation,
                ratio,
                floating,
                float_first,
                float_second,
                first,
                second,
            } => {
                if *floating {
                    // Each half keeps its own fractional rect; no gap between
                    // them, and they may overlap.
                    first.layout_recursive(float_first.to_rect(area), gap, out);
                    second.layout_recursive(float_second.to_rect(area), gap, out);
                    return;
                }
                match orientation {
                    Orientation::Horizontal => {
                        let first_width = ((area.width - gap) as f32 * ratio) as i32;
                        let second_width = area.width - gap - first_width;
                        let first_area = Rect::new(area.x, area.y, first_width, area.height);
                        let second_area = Rect::new(
                            area.x + first_width + gap,
                            area.y,
                            second_width,
                            area.height,
                        );
                        first.layout_recursive(first_area, gap, out);
                        second.layout_recursive(second_area, gap, out);
                    }
                    Orientation::Vertical => {
                        let first_height = ((area.height - gap) as f32 * ratio) as i32;
                        let second_height = area.height - gap - first_height;
                        let first_area = Rect::new(area.x, area.y, area.width, first_height);
                        let second_area = Rect::new(
                            area.x,
                            area.y + first_height + gap,
                            area.width,
                            second_height,
                        );
                        first.layout_recursive(first_area, gap, out);
                        second.layout_recursive(second_area, gap, out);
                    }
                }
            }
        }
    }

    /// Collect all frame IDs in tree order.
    pub fn all_frame_ids(&self) -> Vec<FrameId> {
        let mut ids = Vec::new();
        self.collect_frame_ids(&mut ids);
        ids
    }

    fn collect_frame_ids(&self, out: &mut Vec<FrameId>) {
        match self {
            SplitNode::Leaf(frame) => out.push(frame.id),
            SplitNode::Split { first, second, .. } => {
                first.collect_frame_ids(out);
                second.collect_frame_ids(out);
            }
        }
    }

    /// Find the neighbor frame in a given direction from the target frame.
    /// Uses the calculated layout geometry to determine adjacency.
    pub fn find_neighbor(
        &self,
        target_id: FrameId,
        direction: Direction,
        area: Rect,
        gap: i32,
    ) -> Option<FrameId> {
        let layout = self.calculate_layout(area, gap);
        let target_rect = layout
            .iter()
            .find(|(id, _)| *id == target_id)
            .map(|(_, r)| *r)?;

        let mut best: Option<(FrameId, i32)> = None;

        for &(id, rect) in &layout {
            if id == target_id {
                continue;
            }

            let (is_candidate, distance) = match direction {
                Direction::Left => {
                    let overlap = vertical_overlap(target_rect, rect);
                    (
                        rect.x + rect.width <= target_rect.x && overlap > 0,
                        target_rect.x - (rect.x + rect.width),
                    )
                }
                Direction::Right => {
                    let overlap = vertical_overlap(target_rect, rect);
                    (
                        rect.x >= target_rect.x + target_rect.width && overlap > 0,
                        rect.x - (target_rect.x + target_rect.width),
                    )
                }
                Direction::Up => {
                    let overlap = horizontal_overlap(target_rect, rect);
                    (
                        rect.y + rect.height <= target_rect.y && overlap > 0,
                        target_rect.y - (rect.y + rect.height),
                    )
                }
                Direction::Down => {
                    let overlap = horizontal_overlap(target_rect, rect);
                    (
                        rect.y >= target_rect.y + target_rect.height && overlap > 0,
                        rect.y - (target_rect.y + target_rect.height),
                    )
                }
            };

            if is_candidate {
                if let Some((_, best_dist)) = best {
                    if distance < best_dist {
                        best = Some((id, distance));
                    }
                } else {
                    best = Some((id, distance));
                }
            }
        }

        best.map(|(id, _)| id)
    }

    /// Adjust the split ratio of the nearest ancestor split in the given direction.
    #[allow(dead_code)]
    pub fn resize_frame(&mut self, target_id: FrameId, direction: Direction, delta: f32) -> bool {
        !self
            .resize_frame_affected(target_id, direction, delta)
            .is_empty()
    }

    /// Like [`SplitNode::resize_frame`], but returns all frame ids inside the
    /// split whose ratio changed (empty if no matching non-floating ancestor
    /// split existed).
    pub fn resize_frame_affected(
        &mut self,
        target_id: FrameId,
        direction: Direction,
        delta: f32,
    ) -> Vec<FrameId> {
        match self {
            SplitNode::Leaf(_) => Vec::new(),
            SplitNode::Split {
                orientation,
                ratio,
                floating,
                first,
                second,
                ..
            } => {
                let axis_matches = match direction {
                    Direction::Left | Direction::Right => *orientation == Orientation::Horizontal,
                    Direction::Up | Direction::Down => *orientation == Orientation::Vertical,
                };

                let in_first = first.contains_frame(target_id);
                let in_second = !in_first && second.contains_frame(target_id);
                if !in_first && !in_second {
                    return Vec::new();
                }

                // Recurse into the child containing target_id first so the
                // deepest matching non-floating split handles the resize.
                let affected = if in_first {
                    first.resize_frame_affected(target_id, direction, delta)
                } else {
                    second.resize_frame_affected(target_id, direction, delta)
                };
                if !affected.is_empty() {
                    return affected;
                }

                // Floating splits ignore `ratio`; let any outer non-floating
                // ancestor handle the keyboard resize instead.
                if *floating || !axis_matches {
                    return Vec::new();
                }

                // Absolute direction: Up/Left always shrinks the first child
                // (moves boundary up/left); Down/Right always grows it.
                let adjustment = match direction {
                    Direction::Left | Direction::Up => -delta,
                    Direction::Right | Direction::Down => delta,
                };
                *ratio = (*ratio + adjustment).clamp(0.1, 0.9);
                self.all_frame_ids()
            }
        }
    }

    /// Toggle the orientation of the parent split containing the target frame.
    pub fn toggle_orientation(&mut self, target_id: FrameId) -> bool {
        match self {
            SplitNode::Leaf(_) => false,
            SplitNode::Split {
                orientation,
                first,
                second,
                ..
            } => {
                let in_first = first.contains_frame(target_id);
                let in_second = second.contains_frame(target_id);
                if in_first || in_second {
                    // Try children first (deepest match wins)
                    let handled =
                        first.toggle_orientation(target_id) || second.toggle_orientation(target_id);
                    if !handled {
                        // We are the direct parent — toggle
                        *orientation = match *orientation {
                            Orientation::Horizontal => Orientation::Vertical,
                            Orientation::Vertical => Orientation::Horizontal,
                        };
                        return true;
                    }
                    return handled;
                }
                false
            }
        }
    }

    /// Toggle floating mode for the nearest ancestor split of the target frame.
    ///
    /// Turning on initialises each half's float rect from its current layout,
    /// so nothing jumps. Turning off derives a new ratio from the float rects
    /// along the split's axis, so toggling on and straight back off restores
    /// the layout.
    pub fn toggle_floating(&mut self, target_id: FrameId, area: Rect, gap: i32) -> bool {
        match self {
            SplitNode::Leaf(_) => false,
            SplitNode::Split {
                orientation,
                ratio,
                floating,
                float_first,
                float_second,
                first,
                second,
            } => {
                let in_first = first.contains_frame(target_id);
                let in_second = second.contains_frame(target_id);
                if !(in_first || in_second) {
                    return false;
                }
                let (first_area, second_area) = if *floating {
                    (float_first.to_rect(area), float_second.to_rect(area))
                } else {
                    split_child_areas(*orientation, area, *ratio, gap)
                };
                // Try children first (deepest floating split wins).
                let handled = first.toggle_floating(target_id, first_area, gap)
                    || second.toggle_floating(target_id, second_area, gap);
                if handled {
                    return true;
                }
                // We are the direct ancestor — toggle.
                if *floating {
                    *floating = false;
                    *ratio = derive_ratio(*orientation, *float_first, *float_second);
                    *float_first = FloatRect::full();
                    *float_second = FloatRect::full();
                } else {
                    *floating = true;
                    *float_first = FloatRect::from_rect(first_area, area);
                    *float_second = FloatRect::from_rect(second_area, area);
                }
                true
            }
        }
    }

    /// Path (true = first child at each step) from the root to the nearest
    /// floating-split ancestor of `target_id`. An empty path means `self` is
    /// the floating split. Returns None when the frame is not inside one.
    pub fn floating_split_path(&self, target_id: FrameId) -> Option<Vec<bool>> {
        match self {
            SplitNode::Leaf(_) => None,
            SplitNode::Split {
                floating,
                first,
                second,
                ..
            } => {
                if !(first.contains_frame(target_id) || second.contains_frame(target_id)) {
                    return None;
                }
                if let Some(mut p) = first.floating_split_path(target_id) {
                    p.insert(0, true);
                    return Some(p);
                }
                if let Some(mut p) = second.floating_split_path(target_id) {
                    p.insert(0, false);
                    return Some(p);
                }
                (*floating).then(Vec::new)
            }
        }
    }

    /// The other half's first frame when the focused frame is inside a floating
    /// split. Used for direction navigation between overlapping halves.
    pub fn floating_sibling(&self, target_id: FrameId) -> Option<FrameId> {
        match self {
            SplitNode::Leaf(_) => None,
            SplitNode::Split {
                floating,
                first,
                second,
                ..
            } => {
                let in_first = first.contains_frame(target_id);
                let in_second = second.contains_frame(target_id);
                if in_first || in_second {
                    if let Some(s) = first
                        .floating_sibling(target_id)
                        .or_else(|| second.floating_sibling(target_id))
                    {
                        return Some(s);
                    }
                    if *floating {
                        let sibling = if in_first { &**second } else { &**first };
                        return Some(sibling.first_frame_id());
                    }
                }
                None
            }
        }
    }

    /// Locate the floating split that directly contains `target_id`, returning
    /// the path to it, which half holds the frame, that half's fractional rect,
    /// and the split's own area. Needed to start a floating resize drag.
    pub fn floating_half_info(
        &self,
        target_id: FrameId,
        area: Rect,
        gap: i32,
    ) -> Option<(Vec<bool>, bool, FloatRect, Rect)> {
        match self {
            SplitNode::Leaf(_) => None,
            SplitNode::Split {
                orientation,
                ratio,
                floating,
                float_first,
                float_second,
                first,
                second,
            } => {
                let in_first = first.contains_frame(target_id);
                let in_second = second.contains_frame(target_id);
                if !(in_first || in_second) {
                    return None;
                }
                let (first_area, second_area) = if *floating {
                    (float_first.to_rect(area), float_second.to_rect(area))
                } else {
                    split_child_areas(*orientation, area, *ratio, gap)
                };
                let (child_area, child) = if in_first {
                    (first_area, &**first)
                } else {
                    (second_area, &**second)
                };
                if let Some((mut p, half, rect, split_area)) =
                    child.floating_half_info(target_id, child_area, gap)
                {
                    p.insert(0, in_first);
                    return Some((p, half, rect, split_area));
                }
                if *floating {
                    let (half, rect) = if in_first {
                        (true, *float_first)
                    } else {
                        (false, *float_second)
                    };
                    Some((vec![], half, rect, area))
                } else {
                    None
                }
            }
        }
    }

    /// Move the edges of one floating half to the given fractional targets.
    ///
    /// `path` locates the floating split (see [`SplitNode::floating_split_path`]),
    /// `first_half` picks which half, and the four edges are fractional
    /// coordinates (0..1 of the split area). The caller passes the current
    /// value for any edge that should stay put. Clamped so the half never
    /// shrinks below [`MIN_FLOAT_SIZE`] and never leaves the split area.
    pub fn set_floating_half_edges(
        &mut self,
        path: &[bool],
        first_half: bool,
        left: f32,
        right: f32,
        top: f32,
        bottom: f32,
    ) -> bool {
        match self {
            SplitNode::Leaf(_) => false,
            SplitNode::Split {
                floating,
                float_first,
                float_second,
                first,
                second,
                ..
            } => {
                if !path.is_empty() {
                    return if path[0] {
                        first.set_floating_half_edges(
                            &path[1..],
                            first_half,
                            left,
                            right,
                            top,
                            bottom,
                        )
                    } else {
                        second.set_floating_half_edges(
                            &path[1..],
                            first_half,
                            left,
                            right,
                            top,
                            bottom,
                        )
                    };
                }
                if !*floating {
                    return false;
                }
                let left = left.clamp(0.0, 1.0);
                let right = right.clamp(0.0, 1.0);
                let top = top.clamp(0.0, 1.0);
                let bottom = bottom.clamp(0.0, 1.0);
                let width = (right - left).clamp(MIN_FLOAT_SIZE, 1.0);
                let height = (bottom - top).clamp(MIN_FLOAT_SIZE, 1.0);
                let x = left.clamp(0.0, 1.0 - width);
                let y = top.clamp(0.0, 1.0 - height);
                let rect = FloatRect {
                    x,
                    y,
                    width,
                    height,
                };
                if first_half {
                    *float_first = rect;
                } else {
                    *float_second = rect;
                }
                true
            }
        }
    }

    /// Adjust the split ratio closest to the pointer position.
    /// `area` is the output rect, `px`/`py` is the pointer position.
    pub fn adjust_ratio_at(
        &mut self,
        area: Rect,
        px: i32,
        py: i32,
        gap: i32,
    ) -> bool {
        match self {
            SplitNode::Leaf(_) => false,
            SplitNode::Split {
                orientation,
                ratio,
                first,
                second,
                ..
            } => {
                let half_gap = gap / 2;
                // Compute the boundary position for this split
                let boundary = match orientation {
                    Orientation::Horizontal => {
                        let first_w = ((area.width - gap) as f32 * *ratio) as i32;
                        area.x + first_w + half_gap
                    }
                    Orientation::Vertical => {
                        let first_h = ((area.height - gap) as f32 * *ratio) as i32;
                        area.y + first_h + half_gap
                    }
                };

                // Distance from pointer to this boundary
                let dist = match orientation {
                    Orientation::Horizontal => (px - boundary).abs(),
                    Orientation::Vertical => (py - boundary).abs(),
                };

                // Compute child areas
                let (first_area, second_area) = match orientation {
                    Orientation::Horizontal => {
                        let fw = ((area.width - gap) as f32 * *ratio) as i32;
                        let sw = area.width - gap - fw;
                        (
                            Rect::new(area.x, area.y, fw, area.height),
                            Rect::new(area.x + fw + gap, area.y, sw, area.height),
                        )
                    }
                    Orientation::Vertical => {
                        let fh = ((area.height - gap) as f32 * *ratio) as i32;
                        let sh = area.height - gap - fh;
                        (
                            Rect::new(area.x, area.y, area.width, fh),
                            Rect::new(area.x, area.y + fh + gap, area.width, sh),
                        )
                    }
                };

                // Check if a child split has a CLOSER boundary on the same axis.
                // Only recurse into the child that contains the pointer.
                let in_first = match orientation {
                    Orientation::Horizontal => px < boundary,
                    Orientation::Vertical => py < boundary,
                };
                let child_area = if in_first { first_area } else { second_area };
                let child = if in_first { &mut *first } else { &mut *second };

                // Find the child's closest boundary distance (if it has one)
                let child_closest = child.closest_boundary_dist(child_area, px, py, gap);

                if let Some(child_dist) = child_closest
                    && child_dist < dist
                    && child.adjust_ratio_at(child_area, px, py, gap)
                {
                    return true;
                }

                // This boundary is closest — set ratio so boundary is at pointer position.
                // This is absolute (not delta-based) so it doesn't lag behind slow windows.
                let new_ratio = match orientation {
                    Orientation::Horizontal => {
                        let usable = (area.width - gap) as f32;
                        if usable > 0.0 { (px - area.x) as f32 / usable } else { *ratio }
                    }
                    Orientation::Vertical => {
                        let usable = (area.height - gap) as f32;
                        if usable > 0.0 { (py - area.y) as f32 / usable } else { *ratio }
                    }
                };
                let clamped = new_ratio.clamp(0.1, 0.9);
                if (clamped - *ratio).abs() > 0.001 {
                    *ratio = clamped;
                    return true;
                }

                false
            }
        }
    }

    /// Find the closest boundary path for a specific axis.
    /// Returns the path to the closest split boundary that matches the given orientation.
    pub fn find_closest_boundary_path_for_axis(
        &self,
        area: Rect,
        px: i32,
        py: i32,
        gap: i32,
        target_axis: Orientation,
    ) -> Option<(Vec<bool>, i32)> {
        // Returns (path, distance)
        match self {
            SplitNode::Leaf(_) => None,
            SplitNode::Split {
                orientation,
                ratio,
                first,
                second,
                ..
            } => {
                let half_gap = gap / 2;
                let (first_area, second_area) = match orientation {
                    Orientation::Horizontal => {
                        let fw = ((area.width - gap) as f32 * *ratio) as i32;
                        let sw = area.width - gap - fw;
                        (
                            Rect::new(area.x, area.y, fw, area.height),
                            Rect::new(area.x + fw + gap, area.y, sw, area.height),
                        )
                    }
                    Orientation::Vertical => {
                        let fh = ((area.height - gap) as f32 * *ratio) as i32;
                        let sh = area.height - gap - fh;
                        (
                            Rect::new(area.x, area.y, area.width, fh),
                            Rect::new(area.x, area.y + fh + gap, area.width, sh),
                        )
                    }
                };

                // This node's boundary (only if it matches the target axis)
                let this_result = if *orientation == target_axis {
                    let boundary = match orientation {
                        Orientation::Horizontal => {
                            let fw = ((area.width - gap) as f32 * *ratio) as i32;
                            area.x + fw + half_gap
                        }
                        Orientation::Vertical => {
                            let fh = ((area.height - gap) as f32 * *ratio) as i32;
                            area.y + fh + half_gap
                        }
                    };
                    let dist = match orientation {
                        Orientation::Horizontal => (px - boundary).abs(),
                        Orientation::Vertical => (py - boundary).abs(),
                    };
                    Some((vec![], dist))
                } else {
                    None
                };

                // Check children
                let child_first = first
                    .find_closest_boundary_path_for_axis(first_area, px, py, gap, target_axis)
                    .map(|(mut p, d)| {
                        p.insert(0, true);
                        (p, d)
                    });
                let child_second = second
                    .find_closest_boundary_path_for_axis(second_area, px, py, gap, target_axis)
                    .map(|(mut p, d)| {
                        p.insert(0, false);
                        (p, d)
                    });

                [this_result, child_first, child_second]
                    .into_iter()
                    .flatten()
                    .min_by_key(|(_, d)| *d)
            }
        }
    }

    /// Find the path to the closest split boundary from the pointer position.
    /// Returns a list of steps (true = first child, false = second child) to reach the
    /// split node whose boundary is closest, plus its orientation.
    #[allow(dead_code)]
    pub fn find_closest_boundary_path(
        &self,
        area: Rect,
        px: i32,
        py: i32,
        gap: i32,
    ) -> Option<(Vec<bool>, Orientation)> {
        match self {
            SplitNode::Leaf(_) => None,
            SplitNode::Split {
                orientation,
                ratio,
                first,
                second,
                ..
            } => {
                let half_gap = gap / 2;
                let boundary = match orientation {
                    Orientation::Horizontal => {
                        let fw = ((area.width - gap) as f32 * *ratio) as i32;
                        area.x + fw + half_gap
                    }
                    Orientation::Vertical => {
                        let fh = ((area.height - gap) as f32 * *ratio) as i32;
                        area.y + fh + half_gap
                    }
                };
                let dist = match orientation {
                    Orientation::Horizontal => (px - boundary).abs(),
                    Orientation::Vertical => (py - boundary).abs(),
                };

                let (first_area, second_area) = match orientation {
                    Orientation::Horizontal => {
                        let fw = ((area.width - gap) as f32 * *ratio) as i32;
                        let sw = area.width - gap - fw;
                        (
                            Rect::new(area.x, area.y, fw, area.height),
                            Rect::new(area.x + fw + gap, area.y, sw, area.height),
                        )
                    }
                    Orientation::Vertical => {
                        let fh = ((area.height - gap) as f32 * *ratio) as i32;
                        let sh = area.height - gap - fh;
                        (
                            Rect::new(area.x, area.y, area.width, fh),
                            Rect::new(area.x, area.y + fh + gap, area.width, sh),
                        )
                    }
                };

                // Check children for closer boundaries
                let mut best_dist = dist;
                let mut best_path: Vec<bool> = vec![];
                let mut best_orient = *orientation;

                if let Some((mut child_path, child_orient)) =
                    first.find_closest_boundary_path(first_area, px, py, gap)
                {
                    let child_dist = first
                        .closest_boundary_dist(first_area, px, py, gap)
                        .unwrap_or(i32::MAX);
                    if child_dist < best_dist {
                        best_dist = child_dist;
                        child_path.insert(0, true);
                        best_path = child_path;
                        best_orient = child_orient;
                    }
                }
                if let Some((mut child_path, child_orient)) =
                    second.find_closest_boundary_path(second_area, px, py, gap)
                {
                    let child_dist = second
                        .closest_boundary_dist(second_area, px, py, gap)
                        .unwrap_or(i32::MAX);
                    if child_dist < best_dist {
                        child_path.insert(0, false);
                        best_path = child_path;
                        best_orient = child_orient;
                    }
                }

                Some((best_path, best_orient))
            }
        }
    }

    /// Adjust ratio at a specific split boundary identified by path.
    /// The path is a sequence of steps (true = first child, false = second child).
    /// An empty path means adjust this node's ratio.
    pub fn adjust_ratio_at_path(
        &mut self,
        area: Rect,
        path: &[bool],
        px: i32,
        py: i32,
        gap: i32,
    ) -> bool {
        match self {
            SplitNode::Leaf(_) => false,
            SplitNode::Split {
                orientation,
                ratio,
                first,
                second,
                ..
            } => {
                if path.is_empty() {
                    // This is the target split — set ratio based on pointer position
                    let new_ratio = match orientation {
                        Orientation::Horizontal => {
                            let usable = (area.width - gap) as f32;
                            if usable > 0.0 {
                                (px - area.x) as f32 / usable
                            } else {
                                *ratio
                            }
                        }
                        Orientation::Vertical => {
                            let usable = (area.height - gap) as f32;
                            if usable > 0.0 {
                                (py - area.y) as f32 / usable
                            } else {
                                *ratio
                            }
                        }
                    };
                    let clamped = new_ratio.clamp(0.1, 0.9);
                    if (clamped - *ratio).abs() > 0.001 {
                        *ratio = clamped;
                        return true;
                    }
                    false
                } else {
                    // Recurse into the specified child
                    let (first_area, second_area) = match orientation {
                        Orientation::Horizontal => {
                            let fw = ((area.width - gap) as f32 * *ratio) as i32;
                            let sw = area.width - gap - fw;
                            (
                                Rect::new(area.x, area.y, fw, area.height),
                                Rect::new(area.x + fw + gap, area.y, sw, area.height),
                            )
                        }
                        Orientation::Vertical => {
                            let fh = ((area.height - gap) as f32 * *ratio) as i32;
                            let sh = area.height - gap - fh;
                            (
                                Rect::new(area.x, area.y, area.width, fh),
                                Rect::new(area.x, area.y + fh + gap, area.width, sh),
                            )
                        }
                    };
                    if path[0] {
                        first.adjust_ratio_at_path(first_area, &path[1..], px, py, gap)
                    } else {
                        second.adjust_ratio_at_path(second_area, &path[1..], px, py, gap)
                    }
                }
            }
        }
    }

    /// Get the boundary position and orientation at a specific path.
    /// Returns (boundary_position, orientation) or None if path is invalid.
    pub fn boundary_at_path(
        &self,
        area: Rect,
        path: &[bool],
        gap: i32,
    ) -> Option<(i32, Orientation)> {
        match self {
            SplitNode::Leaf(_) => None,
            SplitNode::Split {
                orientation,
                ratio,
                first,
                second,
                ..
            } => {
                let half_gap = gap / 2;
                if path.is_empty() {
                    let boundary = match orientation {
                        Orientation::Horizontal => {
                            let fw = ((area.width - gap) as f32 * *ratio) as i32;
                            area.x + fw + half_gap
                        }
                        Orientation::Vertical => {
                            let fh = ((area.height - gap) as f32 * *ratio) as i32;
                            area.y + fh + half_gap
                        }
                    };
                    Some((boundary, *orientation))
                } else {
                    let (first_area, second_area) = match orientation {
                        Orientation::Horizontal => {
                            let fw = ((area.width - gap) as f32 * *ratio) as i32;
                            let sw = area.width - gap - fw;
                            (
                                Rect::new(area.x, area.y, fw, area.height),
                                Rect::new(area.x + fw + gap, area.y, sw, area.height),
                            )
                        }
                        Orientation::Vertical => {
                            let fh = ((area.height - gap) as f32 * *ratio) as i32;
                            let sh = area.height - gap - fh;
                            (
                                Rect::new(area.x, area.y, area.width, fh),
                                Rect::new(area.x, area.y + fh + gap, area.width, sh),
                            )
                        }
                    };
                    if path[0] {
                        first.boundary_at_path(first_area, &path[1..], gap)
                    } else {
                        second.boundary_at_path(second_area, &path[1..], gap)
                    }
                }
            }
        }
    }

    /// Collect all frame ids inside the subtree reached by `path`
    /// (`true` = first child, `false` = second child).
    pub fn frame_ids_at_path(&self, path: &[bool]) -> Vec<FrameId> {
        if path.is_empty() {
            return self.all_frame_ids();
        }
        match self {
            SplitNode::Leaf(_) => Vec::new(),
            SplitNode::Split { first, second, .. } => {
                if path[0] {
                    first.frame_ids_at_path(&path[1..])
                } else {
                    second.frame_ids_at_path(&path[1..])
                }
            }
        }
    }

    /// Collect all frame ids inside one half (`first_half`) of the split reached
    /// by `path`. Used to find which frames resize during a floating-split drag.
    pub fn frame_ids_in_half(&self, path: &[bool], first_half: bool) -> Vec<FrameId> {
        match self {
            SplitNode::Leaf(_) => Vec::new(),
            SplitNode::Split { first, second, .. } => {
                if path.is_empty() {
                    if first_half {
                        first.all_frame_ids()
                    } else {
                        second.all_frame_ids()
                    }
                } else if path[0] {
                    first.frame_ids_in_half(&path[1..], first_half)
                } else {
                    second.frame_ids_in_half(&path[1..], first_half)
                }
            }
        }
    }

    /// Adjust ratio by frame id (used in tests and keyboard resize).
    #[cfg(test)]
    pub fn adjust_ratio(&mut self, target_id: FrameId, dx: f32, dy: f32) -> bool {
        self.adjust_ratio_axis(target_id, Orientation::Horizontal, dx)
            | self.adjust_ratio_axis(target_id, Orientation::Vertical, dy)
    }

    #[cfg(test)]
    fn adjust_ratio_axis(&mut self, target_id: FrameId, axis: Orientation, delta: f32) -> bool {
        if delta.abs() < 0.0001 {
            return false;
        }
        match self {
            SplitNode::Leaf(_) => false,
            SplitNode::Split {
                orientation,
                ratio,
                first,
                second,
                ..
            } => {
                let in_first = first.contains_frame(target_id);
                let in_second = second.contains_frame(target_id);

                if !(in_first || in_second) {
                    return first.adjust_ratio_axis(target_id, axis, delta)
                        || second.adjust_ratio_axis(target_id, axis, delta);
                }

                let handled = if in_first {
                    first.adjust_ratio_axis(target_id, axis, delta)
                } else {
                    second.adjust_ratio_axis(target_id, axis, delta)
                };

                if !handled && *orientation == axis {
                    *ratio = (*ratio + delta).clamp(0.1, 0.9);
                    return true;
                }
                handled
            }
        }
    }

    /// Find the distance from pointer to the closest split boundary in this subtree.
    fn closest_boundary_dist(&self, area: Rect, px: i32, py: i32, gap: i32) -> Option<i32> {
        match self {
            SplitNode::Leaf(_) => None,
            SplitNode::Split {
                orientation,
                ratio,
                first,
                second,
                ..
            } => {
                let boundary = match orientation {
                    Orientation::Horizontal => {
                        let fw = ((area.width - gap) as f32 * *ratio) as i32;
                        area.x + fw + gap / 2
                    }
                    Orientation::Vertical => {
                        let fh = ((area.height - gap) as f32 * *ratio) as i32;
                        area.y + fh + gap / 2
                    }
                };
                let dist = match orientation {
                    Orientation::Horizontal => (px - boundary).abs(),
                    Orientation::Vertical => (py - boundary).abs(),
                };
                // Also check children
                let (first_area, second_area) = match orientation {
                    Orientation::Horizontal => {
                        let fw = ((area.width - gap) as f32 * *ratio) as i32;
                        let sw = area.width - gap - fw;
                        (Rect::new(area.x, area.y, fw, area.height),
                         Rect::new(area.x + fw + gap, area.y, sw, area.height))
                    }
                    Orientation::Vertical => {
                        let fh = ((area.height - gap) as f32 * *ratio) as i32;
                        let sh = area.height - gap - fh;
                        (Rect::new(area.x, area.y, area.width, fh),
                         Rect::new(area.x, area.y + fh + gap, area.width, sh))
                    }
                };
                let child_dist = first.closest_boundary_dist(first_area, px, py, gap)
                    .into_iter()
                    .chain(second.closest_boundary_dist(second_area, px, py, gap))
                    .min();
                Some(child_dist.map_or(dist, |cd| cd.min(dist)))
            }
        }
    }

    fn contains_frame(&self, target_id: FrameId) -> bool {
        match self {
            SplitNode::Leaf(frame) => frame.id == target_id,
            SplitNode::Split { first, second, .. } => {
                first.contains_frame(target_id) || second.contains_frame(target_id)
            }
        }
    }
}

/// The two child areas of a (non-floating) split.
fn split_child_areas(orientation: Orientation, area: Rect, ratio: f32, gap: i32) -> (Rect, Rect) {
    match orientation {
        Orientation::Horizontal => {
            let first_width = ((area.width - gap) as f32 * ratio) as i32;
            let second_width = area.width - gap - first_width;
            (
                Rect::new(area.x, area.y, first_width, area.height),
                Rect::new(
                    area.x + first_width + gap,
                    area.y,
                    second_width,
                    area.height,
                ),
            )
        }
        Orientation::Vertical => {
            let first_height = ((area.height - gap) as f32 * ratio) as i32;
            let second_height = area.height - gap - first_height;
            (
                Rect::new(area.x, area.y, area.width, first_height),
                Rect::new(
                    area.x,
                    area.y + first_height + gap,
                    area.width,
                    second_height,
                ),
            )
        }
    }
}

/// Recover a split ratio from two float rects along the split's axis.
fn derive_ratio(orientation: Orientation, first: FloatRect, second: FloatRect) -> f32 {
    // f64 keeps the share accurate enough to reproduce the pixel layout.
    let ratio = match orientation {
        Orientation::Horizontal => {
            let (a, b) = (first.width as f64, second.width as f64);
            let total = a + b;
            if total > 0.0 { a / total } else { 0.5 }
        }
        Orientation::Vertical => {
            let (a, b) = (first.height as f64, second.height as f64);
            let total = a + b;
            if total > 0.0 { a / total } else { 0.5 }
        }
    };
    (ratio as f32).clamp(0.1, 0.9)
}

/// Direction for focus/move navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "left" => Some(Direction::Left),
            "right" => Some(Direction::Right),
            "up" => Some(Direction::Up),
            "down" => Some(Direction::Down),
            _ => None,
        }
    }
}

pub fn vertical_overlap(a: Rect, b: Rect) -> i32 {
    let top = a.y.max(b.y);
    let bottom = (a.y + a.height).min(b.y + b.height);
    (bottom - top).max(0)
}

pub fn horizontal_overlap(a: Rect, b: Rect) -> i32 {
    let left = a.x.max(b.x);
    let right = (a.x + a.width).min(b.x + b.width);
    (right - left).max(0)
}

impl fmt::Display for SplitNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.fmt_indent(f, 0)
    }
}

impl SplitNode {
    fn fmt_indent(&self, f: &mut fmt::Formatter<'_>, indent: usize) -> fmt::Result {
        let pad = " ".repeat(indent);
        match self {
            SplitNode::Leaf(frame) => {
                let name = frame.name.as_deref().unwrap_or("(unnamed)");
                write!(
                    f,
                    "{pad}Frame[{}] {name} ({} windows)",
                    frame.id.0,
                    frame.windows.len()
                )
            }
            SplitNode::Split {
                orientation,
                ratio,
                first,
                second,
                ..
            } => {
                let dir = match orientation {
                    Orientation::Horizontal => "H",
                    Orientation::Vertical => "V",
                };
                writeln!(f, "{pad}Split({dir}, {ratio:.2})")?;
                first.fmt_indent(f, indent + 2)?;
                writeln!(f)?;
                second.fmt_indent(f, indent + 2)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_single_frame_layout() {
        let tree = SplitNode::single_frame();
        let layout = tree.calculate_layout(Rect::new(0, 0, 1920, 1080), 4);
        assert_eq!(layout.len(), 1);
        assert_eq!(layout[0].1, Rect::new(0, 0, 1920, 1080));
    }

    #[test]
    fn test_hsplit_layout() {
        let tree = SplitNode::hsplit(0.5);
        let layout = tree.calculate_layout(Rect::new(0, 0, 1920, 1080), 4);
        assert_eq!(layout.len(), 2);
        assert_eq!(layout[0].1.width, 958); // (1920-4)/2 = 958
        assert_eq!(layout[1].1.width, 958);
        assert_eq!(layout[1].1.x, 962); // 958 + 4
    }

    #[test]
    fn test_split_frame() {
        let mut tree = SplitNode::single_frame();
        let first_id = tree.first_frame_id();
        let new_id = tree.split_frame(first_id, Orientation::Horizontal, 0.5);
        assert!(new_id.is_some());
        let layout = tree.calculate_layout(Rect::new(0, 0, 1920, 1080), 4);
        assert_eq!(layout.len(), 2);
    }

    #[test]
    fn split_frame_at_can_place_the_new_frame_first() {
        let mut tree = SplitNode::single_frame();
        let existing = tree.first_frame_id();
        tree.find_frame_mut(existing).unwrap().add_window(WindowRef {
            window_id: 1,
            app_id: "foot".to_string(),
            title: "terminal".to_string(),
        });

        let new_id = tree
            .split_frame_at(existing, Orientation::Vertical, 0.5, true)
            .unwrap();

        // The new (empty) frame takes the top slot; the existing frame keeps
        // its id and its window and moves below it.
        let layout = tree.calculate_layout(Rect::new(0, 0, 1000, 800), 0);
        let new_rect = layout.iter().find(|(id, _)| *id == new_id).unwrap().1;
        let old_rect = layout.iter().find(|(id, _)| *id == existing).unwrap().1;
        assert!(new_rect.y < old_rect.y);
        assert_eq!(tree.find_frame(existing).unwrap().windows.len(), 1);
        assert!(tree.find_frame(new_id).unwrap().is_empty());
    }

    #[test]
    fn replace_window_keeps_tab_position() {
        let mut frame = Frame::new();
        for id in [1, 2, 3] {
            frame.add_window(WindowRef {
                window_id: id,
                app_id: "a".to_string(),
                title: "t".to_string(),
            });
        }
        frame.set_active_tab(1);

        let old = frame
            .replace_window(
                2,
                WindowRef {
                    window_id: 9,
                    app_id: "b".to_string(),
                    title: "u".to_string(),
                },
            )
            .unwrap();

        assert_eq!(old.window_id, 2);
        assert_eq!(frame.active_tab, 1);
        assert_eq!(
            frame.windows.iter().map(|w| w.window_id).collect::<Vec<_>>(),
            vec![1, 9, 3]
        );
        // The replacement inherits the old window's place in the MRU stack, so
        // closing it hands focus back to whatever was focused before.
        frame.remove_window(9);
        assert_eq!(frame.active_window().unwrap().window_id, 3);
    }

    #[test]
    fn test_remove_empty_frame() {
        let mut tree = SplitNode::hsplit(0.5);
        let ids = tree.all_frame_ids();
        assert_eq!(ids.len(), 2);
        // Remove second frame (it's empty)
        assert!(tree.remove_frame(ids[1]));
        // Tree should now be a single leaf
        let layout = tree.calculate_layout(Rect::new(0, 0, 1920, 1080), 4);
        assert_eq!(layout.len(), 1);
    }

    #[test]
    fn test_frame_tabbing() {
        let mut frame = Frame::new();
        assert!(frame.is_empty());
        frame.add_window(WindowRef {
            window_id: 1,
            app_id: "foot".to_string(),
            title: "terminal".to_string(),
        });
        frame.add_window(WindowRef {
            window_id: 2,
            app_id: "firefox".to_string(),
            title: "browser".to_string(),
        });
        assert_eq!(frame.active_tab, 1); // last added is active
        frame.prev_tab();
        assert_eq!(frame.active_tab, 0);
        frame.next_tab();
        assert_eq!(frame.active_tab, 1);
        frame.remove_window(2);
        assert_eq!(frame.active_tab, 0);
        assert_eq!(frame.window_count(), 1);
    }

    fn mkwin(id: u64) -> WindowRef {
        WindowRef {
            window_id: id,
            app_id: format!("app{id}"),
            title: format!("w{id}"),
        }
    }

    #[test]
    fn test_close_returns_to_previously_focused_tab() {
        // Scenario: open A, B, C (focus C). Switch back to A. Open D from A
        // (D becomes active). Close D -> should return to A, not B/C.
        let mut frame = Frame::new();
        frame.add_window(mkwin(1)); // A active
        frame.add_window(mkwin(2)); // B active
        frame.add_window(mkwin(3)); // C active
        frame.set_active_tab(0); // back to A
        frame.add_window(mkwin(4)); // D opened, becomes active
        assert_eq!(frame.windows[frame.active_tab].window_id, 4);

        frame.remove_window(4);
        // Should return to A (previously focused), not next index (B).
        assert_eq!(frame.windows[frame.active_tab].window_id, 1);
    }

    #[test]
    fn test_close_walks_mru_chain() {
        // Open A, B, C, D in order. Focus sequence: A, C, B, D.
        // Close D -> B. Close B -> C. Close C -> A.
        let mut frame = Frame::new();
        frame.add_window(mkwin(1));
        frame.add_window(mkwin(2));
        frame.add_window(mkwin(3));
        frame.add_window(mkwin(4));
        frame.set_active_tab(0); // A
        frame.set_active_tab(2); // C
        frame.set_active_tab(1); // B
        frame.set_active_tab(3); // D

        frame.remove_window(4);
        assert_eq!(frame.windows[frame.active_tab].window_id, 2); // B
        frame.remove_window(2);
        assert_eq!(frame.windows[frame.active_tab].window_id, 3); // C
        frame.remove_window(3);
        assert_eq!(frame.windows[frame.active_tab].window_id, 1); // A
    }

    #[test]
    fn test_close_non_active_tab_keeps_active() {
        let mut frame = Frame::new();
        frame.add_window(mkwin(1));
        frame.add_window(mkwin(2));
        frame.add_window(mkwin(3));
        // active = C (index 2)
        frame.remove_window(1); // remove A (non-active)
        // C should still be active, now at index 1.
        assert_eq!(frame.windows[frame.active_tab].window_id, 3);
        assert_eq!(frame.active_tab, 1);
    }

    #[test]
    fn test_close_falls_back_when_history_empty() {
        // Manually constructed frame with no history seeding (simulating restore).
        let mut frame = Frame::new();
        frame.add_window_quiet(mkwin(1));
        frame.add_window_quiet(mkwin(2));
        frame.add_window_quiet(mkwin(3));
        frame.active_tab = 1; // direct field write — bypasses history
        // History contains 1,2,3 from add_window_quiet seeding.
        // Removing the active tab: history.last() = 3, so we go to 3.
        frame.remove_window(2);
        assert_eq!(frame.windows[frame.active_tab].window_id, 3);
    }

    #[test]
    fn test_neighbor_finding() {
        let tree = SplitNode::hsplit(0.5);
        let ids = tree.all_frame_ids();
        let area = Rect::new(0, 0, 1920, 1080);
        // From first frame, right neighbor should be second frame
        let neighbor = tree.find_neighbor(ids[0], Direction::Right, area, 4);
        assert_eq!(neighbor, Some(ids[1]));
        // From second frame, left neighbor should be first frame
        let neighbor = tree.find_neighbor(ids[1], Direction::Left, area, 4);
        assert_eq!(neighbor, Some(ids[0]));
        // No vertical neighbors in a horizontal split
        let neighbor = tree.find_neighbor(ids[0], Direction::Up, area, 4);
        assert_eq!(neighbor, None);
    }

    #[test]
    fn test_adjust_ratio_vsplit_from_second_child() {
        // Vertical split: top frame (first) and bottom frame (second)
        let mut tree = SplitNode::vsplit(0.5);
        let ids = tree.all_frame_ids();
        let bottom = ids[1];

        // Dragging up from bottom frame (negative dy) should shrink top (decrease ratio)
        let initial_ratio = 0.5;
        tree.adjust_ratio(bottom, 0.0, -0.1);
        match &tree {
            SplitNode::Split { ratio, .. } => {
                assert!(
                    *ratio < initial_ratio,
                    "Dragging up from bottom should decrease ratio (shrink top), got {}",
                    ratio
                );
            }
            _ => panic!("Expected split"),
        }
    }

    #[test]
    fn test_adjust_ratio_vsplit_from_first_child() {
        // Dragging down from top frame (positive dy) should grow top (increase ratio)
        let mut tree = SplitNode::vsplit(0.5);
        let ids = tree.all_frame_ids();
        let top = ids[0];

        tree.adjust_ratio(top, 0.0, 0.1);
        match &tree {
            SplitNode::Split { ratio, .. } => {
                assert!(
                    *ratio > 0.5,
                    "Dragging down from top should increase ratio (grow top), got {}",
                    ratio
                );
            }
            _ => panic!("Expected split"),
        }
    }

    // ── Floating split ────────────────────────────────────────────────────

    fn split_flags(tree: &SplitNode) -> Option<(bool, f32, FloatRect, FloatRect)> {
        match tree {
            SplitNode::Split {
                floating,
                ratio,
                float_first,
                float_second,
                ..
            } => Some((*floating, *ratio, *float_first, *float_second)),
            _ => None,
        }
    }

    #[test]
    fn floating_split_halves_can_overlap() {
        let area = Rect::new(0, 0, 1920, 1080);
        let gap = 4;
        let mut tree = SplitNode::hsplit(0.5);
        let ids = tree.all_frame_ids();
        let first = ids[0];
        let second = ids[1];

        assert!(tree.toggle_floating(first, area, gap));
        assert!(tree.set_floating_half_edges(&[], true, 0.0, 0.8, 0.0, 0.5));
        assert!(tree.set_floating_half_edges(&[], false, 0.4, 1.0, 0.3, 0.8));

        let layout = tree.calculate_layout(area, gap);
        let r1 = layout.iter().find(|(id, _)| *id == first).unwrap().1;
        let r2 = layout.iter().find(|(id, _)| *id == second).unwrap().1;
        assert!(
            horizontal_overlap(r1, r2) > 0 && vertical_overlap(r1, r2) > 0,
            "floating halves should overlap, got {r1:?} and {r2:?}"
        );
    }

    #[test]
    fn toggle_floating_round_trip_restores_layout() {
        let area = Rect::new(0, 0, 1920, 1080);
        let gap = 4;
        let mut tree = SplitNode::hsplit(0.6);
        let frame = tree.first_frame_id();

        let before = tree.calculate_layout(area, gap);

        assert!(tree.toggle_floating(frame, area, gap));
        assert!(split_flags(&tree).unwrap().0, "should be floating");

        // Halves keep their rects, so the layout does not jump.
        let during = tree.calculate_layout(area, gap);
        assert_eq!(before, during);

        assert!(tree.toggle_floating(frame, area, gap));
        let (floating, ratio, ..) = split_flags(&tree).unwrap();
        assert!(!floating, "should no longer be floating");
        assert!(
            (ratio - 0.6).abs() < 1e-3,
            "round trip should restore ratio ~0.6, got {ratio}"
        );

        let after = tree.calculate_layout(area, gap);
        assert_eq!(before, after, "layout must be restored after toggling off");
    }

    #[test]
    fn toggle_floating_initializes_halves_from_layout() {
        let area = Rect::new(0, 0, 1920, 1080);
        let gap = 4;
        let mut tree = SplitNode::hsplit(0.5);
        let frame = tree.first_frame_id();
        tree.toggle_floating(frame, area, gap);

        let (_, _, ff, fs) = split_flags(&tree).unwrap();
        // First half: starts at the left edge, width = half of usable width.
        assert!(ff.x.abs() < 1e-6);
        assert!((ff.width - 958.0 / 1920.0).abs() < 1e-3);
        // Second half: starts after first + gap.
        assert!((fs.x - 962.0 / 1920.0).abs() < 1e-3);
        assert!((fs.width - 958.0 / 1920.0).abs() < 1e-3);
    }

    #[test]
    fn set_floating_half_edges_clamps_to_minimum_size() {
        let area = Rect::new(0, 0, 1920, 1080);
        let gap = 4;
        let mut tree = SplitNode::hsplit(0.5);
        let frame = tree.first_frame_id();
        tree.toggle_floating(frame, area, gap);

        // A ridiculously tiny rect clamps up to the minimum size.
        assert!(tree.set_floating_half_edges(&[], true, 0.5, 0.51, 0.5, 0.51));
        let (_, _, ff, _) = split_flags(&tree).unwrap();
        assert!(ff.width >= MIN_FLOAT_SIZE - 1e-6);
        assert!(ff.height >= MIN_FLOAT_SIZE - 1e-6);
    }

    #[test]
    fn set_floating_half_edges_keeps_half_on_area() {
        let area = Rect::new(0, 0, 1920, 1080);
        let gap = 4;
        let mut tree = SplitNode::hsplit(0.5);
        let frame = tree.first_frame_id();
        tree.toggle_floating(frame, area, gap);

        // Edge dragged far off the left/top must clamp back onto the area.
        assert!(tree.set_floating_half_edges(&[], true, -5.0, 0.5, -5.0, 0.4));
        let (_, _, ff, _) = split_flags(&tree).unwrap();
        assert!(
            ff.x >= 0.0,
            "half must not leave the split area, got x={}",
            ff.x
        );
        assert!(
            ff.y >= 0.0,
            "half must not leave the split area, got y={}",
            ff.y
        );
        assert!(ff.x + ff.width <= 1.0 + 1e-6);
        assert!(ff.y + ff.height <= 1.0 + 1e-6);
        // Anchored right/bottom edges must remain at 0.5 / 0.4 rather than jumping to 1.0.
        assert!((ff.width - 0.5).abs() < 1e-5, "got width={}", ff.width);
        assert!((ff.height - 0.4).abs() < 1e-5, "got height={}", ff.height);
    }

    #[test]
    fn test_adjust_ratio_hsplit_from_second_child() {
        // Horizontal split: left (first) and right (second)
        // Dragging left from right frame (negative dx) should shrink left (decrease ratio)
        let mut tree = SplitNode::hsplit(0.5);
        let ids = tree.all_frame_ids();
        let right = ids[1];

        tree.adjust_ratio(right, -0.1, 0.0);
        match &tree {
            SplitNode::Split { ratio, .. } => {
                assert!(
                    *ratio < 0.5,
                    "Dragging left from right should decrease ratio (shrink left), got {}",
                    ratio
                );
            }
            _ => panic!("Expected split"),
        }
    }

    #[test]
    fn frame_ids_at_path_and_in_half_scope_to_subtree() {
        // Layout: [ left | (top_right / bottom_right) ]
        let mut tree = SplitNode::hsplit(0.5);
        let initial = tree.all_frame_ids();
        let left = initial[0];
        let top_right = initial[1];
        let bottom_right = tree
            .split_frame(top_right, Orientation::Vertical, 0.5)
            .unwrap();

        assert_eq!(tree.frame_ids_at_path(&[]), vec![left, top_right, bottom_right]);
        assert_eq!(tree.frame_ids_at_path(&[true]), vec![left]);
        assert_eq!(tree.frame_ids_at_path(&[false]), vec![top_right, bottom_right]);
        assert_eq!(tree.frame_ids_at_path(&[false, true]), vec![top_right]);
        assert!(tree.frame_ids_at_path(&[true, false]).is_empty());

        assert_eq!(tree.frame_ids_in_half(&[], true), vec![left]);
        assert_eq!(
            tree.frame_ids_in_half(&[], false),
            vec![top_right, bottom_right]
        );
        assert_eq!(tree.frame_ids_in_half(&[false], true), vec![top_right]);
        assert_eq!(tree.frame_ids_in_half(&[false], false), vec![bottom_right]);
    }

    #[test]
    fn resize_frame_affected_returns_only_resized_split_frames() {
        // Layout: [ left | (top_right / bottom_right) ]
        let mut tree = SplitNode::hsplit(0.5);
        let initial = tree.all_frame_ids();
        let left = initial[0];
        let top_right = initial[1];
        let bottom_right = tree
            .split_frame(top_right, Orientation::Vertical, 0.5)
            .unwrap();

        // Resizing top_right vertically affects only top_right + bottom_right, not left.
        let v_affected = tree.resize_frame_affected(top_right, Direction::Down, 0.05);
        assert_eq!(v_affected, vec![top_right, bottom_right]);

        // Resizing top_right horizontally walks up to the root hsplit and affects all three.
        let h_affected = tree.resize_frame_affected(top_right, Direction::Left, 0.05);
        assert_eq!(h_affected, vec![left, top_right, bottom_right]);
    }

    #[test]
    fn resize_frame_affected_skips_floating_splits() {
        let area = Rect::new(0, 0, 1920, 1080);
        // [ left | floating_split(top_right / bottom_right) ]
        let mut tree = SplitNode::hsplit(0.5);
        let initial = tree.all_frame_ids();
        let left = initial[0];
        let top_right = initial[1];
        let bottom_right = tree
            .split_frame(top_right, Orientation::Vertical, 0.5)
            .unwrap();
        assert!(tree.toggle_floating(top_right, area, 4));

        // Vertical resize has no non-floating vertical ancestor -> returns empty.
        let v_affected = tree.resize_frame_affected(top_right, Direction::Down, 0.05);
        assert!(v_affected.is_empty());

        // Horizontal resize skips the floating split and resizes the outer normal hsplit.
        let h_affected = tree.resize_frame_affected(top_right, Direction::Left, 0.05);
        assert_eq!(h_affected, vec![left, top_right, bottom_right]);
    }

    #[test]
    fn float_rect_to_rect_handles_zero_or_negative_area_without_panicking() {
        let fr = FloatRect::full();
        let r0 = fr.to_rect(Rect::new(10, 20, 0, 0));
        assert_eq!(r0, Rect::new(10, 20, 1, 1));
        let r_neg = fr.to_rect(Rect::new(5, 5, -10, -20));
        assert_eq!(r_neg, Rect::new(5, 5, 1, 1));
    }
}
