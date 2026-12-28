//! Frame decorations: tab bars drawn as per-window decoration surfaces.
//!
//! Uses river_decoration_v1 (via get_decoration_above) to attach a tab bar
//! surface above each window. The decoration moves with the window automatically.

use std::collections::HashMap;
use std::os::unix::io::{AsFd, AsRawFd, FromRawFd};

use wayland_client::protocol::{
    wl_buffer::WlBuffer,
    wl_compositor::WlCompositor,
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
    wl_surface::WlSurface,
};
use wayland_client::Proxy;
use wayland_client::QueueHandle;

use crate::layout::{Frame, FrameId, Rect};
use crate::protocol::river_decoration_v1::RiverDecorationV1;
use crate::protocol::river_node_v1::RiverNodeV1;
use crate::protocol::river_shell_surface_v1::RiverShellSurfaceV1;
use crate::protocol::river_window_manager_v1::RiverWindowManagerV1;
use crate::protocol::river_window_v1::RiverWindowV1;
use crate::wm::AppData;

/// Height of the tab bar in pixels.
pub const TAB_BAR_HEIGHT: i32 = 24;

use crate::config::Colors;

/// A decoration attached above a specific window.
pub struct WindowDecoration {
    pub surface: WlSurface,
    pub decoration: RiverDecorationV1,
    pub viewport: Option<crate::protocol::wp_viewport::WpViewport>,
    pub buffer: Option<WlBuffer>,
    pub pool: Option<WlShmPool>,
    /// Last drawn width (to avoid unnecessary redraws).
    pub last_width: i32,
    pub last_hash: u64,
    /// Scale the buffer was last rendered at.
    pub last_scale: i32,
}

impl std::fmt::Debug for WindowDecoration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowDecoration")
            .field("last_width", &self.last_width)
            .finish()
    }
}

/// Manages decorations keyed by window id.
#[derive(Debug, Default)]
pub struct DecorationManager {
    pub decorations: HashMap<u64, WindowDecoration>,
    /// Reverse map: wl_surface protocol id → window_id (for click-to-tab)
    pub surface_to_window: HashMap<u32, u64>,
}

impl DecorationManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Force all tab bars to redraw on the next render cycle (e.g. after config reload).
    pub fn invalidate_all(&mut self) {
        for dec in self.decorations.values_mut() {
            dec.last_hash = 0;
            dec.last_width = 0;
        }
    }

    /// Draw a tab bar above a window. Called during the render phase.
    ///
    /// `window_id` - the managed window's id
    /// `window_proxy` - the river window to attach the decoration to
    /// `frame` - the frame this window belongs to
    /// `frame_width` - width of the frame area
    /// `is_focused_frame` - whether this frame has focus
    #[allow(clippy::too_many_arguments)]
    pub fn draw_tab_bar(
        &mut self,
        window_id: u64,
        window_proxy: &RiverWindowV1,
        frame: &Frame,
        frame_width: i32,
        border_width: i32,
        is_focused_frame: bool,
        bound_tabs: &[bool],
        fractional_scale: f64,
        hovered_tab: Option<usize>,
        colors: &Colors,
        shm: &WlShm,
        compositor: &WlCompositor,
        viewporter: Option<&crate::protocol::wp_viewporter::WpViewporter>,
        qh: &QueueHandle<AppData>,
    ) {
        // TODO: fix scale detection timing. For now hardcode 2x for HiDPI.
        let scale = if fractional_scale > 1.0 {
            fractional_scale
        } else {
            2.0
        };
        let buffer_scale = scale.ceil().max(1.0) as i32;

        if frame_width <= 0 || TAB_BAR_HEIGHT <= 0 {
            return;
        }

        let surface_to_window = &mut self.surface_to_window;
        let dec = self.decorations.entry(window_id).or_insert_with(|| {
            let surface = compositor.create_surface(qh, ());
            surface_to_window.insert(surface.id().protocol_id(), window_id);
            let decoration = window_proxy.get_decoration_above(&surface, qh, ());
            let viewport = viewporter.map(|vp| vp.get_viewport(&surface, qh, ()));
            WindowDecoration {
                surface,
                decoration,
                viewport,
                buffer: None,
                pool: None,
                last_width: 0,
                last_hash: 0,
                last_scale: 0,
            }
        });

        // Without wp_viewporter, Wayland requires buffer dimensions to be exact
        // multiples of wl_surface.set_buffer_scale (or wl_surface::invalid_size).
        let (width, height) = if dec.viewport.is_some() {
            (
                (frame_width as f64 * scale).round().max(1.0) as i32,
                (TAB_BAR_HEIGHT as f64 * scale).round().max(1.0) as i32,
            )
        } else {
            (frame_width * buffer_scale, TAB_BAR_HEIGHT * buffer_scale)
        };

        // Compute a simple hash to avoid unnecessary redraws
        let content_hash = compute_hash(frame, is_focused_frame, width)
            ^ (height as u64).wrapping_mul(0x517cc1b7)
            ^ (buffer_scale as u64).wrapping_mul(0x9e3779b9)
            ^ bound_tabs_hash(bound_tabs)
            ^ (hovered_tab.unwrap_or(usize::MAX) as u64).wrapping_mul(0x6c62272e);

        // Use viewport for pixel-perfect fractional scaling:
        // buffer_scale=1, render at exact physical resolution,
        // viewport sets the logical destination size
        if let Some(ref vp) = dec.viewport {
            dec.surface.set_buffer_scale(1);
            vp.set_destination(frame_width, TAB_BAR_HEIGHT);
        } else {
            dec.surface.set_buffer_scale(buffer_scale);
        }

        // Position flush with the frame's top-left corner (above the top border
        // and aligned with the outer left/right borders so the bar never
        // overhangs onto an adjacent frame or monitor).
        dec.decoration
            .set_offset(-border_width, -TAB_BAR_HEIGHT - border_width);

        let needs_redraw = dec.last_width != width
            || dec.last_hash != content_hash
            || dec.last_scale != buffer_scale;

        if needs_redraw {
            // Destroy old buffer/pool
            if let Some(buf) = dec.buffer.take() {
                buf.destroy();
            }
            if let Some(pool) = dec.pool.take() {
                pool.destroy();
            }

            let Some(stride) = width.checked_mul(4) else {
                return;
            };
            let Some(size) = stride.checked_mul(height) else {
                return;
            };

            let fd = match create_shm_file(size as usize) {
                Ok(fd) => fd,
                Err(e) => {
                    log::error!("Failed to create shm file: {e}");
                    return;
                }
            };

            // Map and draw
            let map = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    size as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd.as_fd().as_raw_fd(),
                    0,
                )
            };
            if map == libc::MAP_FAILED {
                log::error!("mmap failed");
                return;
            }

            let pixels = unsafe {
                std::slice::from_raw_parts_mut(map as *mut u32, (width * height) as usize)
            };

            draw_tab_bar_pixels(
                pixels,
                width as usize,
                height as usize,
                frame,
                is_focused_frame,
                bound_tabs,
                hovered_tab,
                colors,
            );

            unsafe {
                libc::munmap(map, size as usize);
            }

            let pool = shm.create_pool(fd.as_fd(), size, qh, ());
            let buffer =
                pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, qh, ());

            dec.surface.attach(Some(&buffer), 0, 0);
            dec.surface.damage_buffer(0, 0, width, height);

            dec.buffer = Some(buffer);
            dec.pool = Some(pool);
            dec.last_width = width;
            dec.last_hash = content_hash;
            dec.last_scale = buffer_scale;
        }

        dec.decoration.sync_next_commit();
        dec.surface.commit();
    }

    /// Given a surface protocol id and click x coordinate, return
    /// (window_id, tab_index) if this is a tab bar click.
    #[allow(dead_code)]
    pub fn tab_click(
        &self,
        surface_id: u32,
        surface_x: f64,
        num_tabs: usize,
        frame_width: i32,
    ) -> Option<(u64, usize)> {
        let window_id = self.surface_to_window.get(&surface_id)?;
        if num_tabs == 0 || frame_width <= 0 {
            return None;
        }
        let tab_width = frame_width as f64 / num_tabs as f64;
        let tab_index = (surface_x / tab_width) as usize;
        let tab_index = tab_index.min(num_tabs - 1);
        Some((*window_id, tab_index))
    }

    /// Remove a window's tiled decoration and its input lookup.
    pub fn remove(&mut self, window_id: u64) {
        if let Some(dec) = self.decorations.remove(&window_id) {
            self.surface_to_window.remove(&dec.surface.id().protocol_id());
            if let Some(buf) = dec.buffer {
                buf.destroy();
            }
            if let Some(pool) = dec.pool {
                pool.destroy();
            }
            dec.decoration.destroy();
            if let Some(viewport) = dec.viewport {
                viewport.destroy();
            }
            dec.surface.destroy();
        }
    }

    /// Remove decorations for windows not in the provided set.
    pub fn cleanup(&mut self, active_window_ids: &[u64]) {
        let to_remove: Vec<u64> = self
            .decorations
            .keys()
            .filter(|id| !active_window_ids.contains(id))
            .copied()
            .collect();
        for id in to_remove {
            self.remove(id);
        }
    }
}

// ── Empty frame indicators using shell surfaces ──────────────────────────

// Empty frame colors are passed via the Colors struct now.

/// A shell surface indicator for an empty frame.
pub struct EmptyFrameIndicator {
    pub surface: WlSurface,
    pub shell_surface: RiverShellSurfaceV1,
    pub node: RiverNodeV1,
    pub buffer: Option<WlBuffer>,
    pub pool: Option<WlShmPool>,
    pub last_width: i32,
    pub last_height: i32,
    pub last_focused: bool,
}

impl std::fmt::Debug for EmptyFrameIndicator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmptyFrameIndicator").finish()
    }
}

/// Manages empty frame indicators.
#[derive(Debug, Default)]
pub struct EmptyFrameManager {
    pub indicators: HashMap<FrameId, EmptyFrameIndicator>,
}

impl EmptyFrameManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Force all empty-frame outlines to redraw on the next render cycle.
    pub fn invalidate_all(&mut self) {
        for ind in self.indicators.values_mut() {
            ind.last_width = 0;
            ind.last_height = 0;
        }
    }

    /// Draw an empty frame border indicator.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_empty_frame(
        &mut self,
        frame_id: FrameId,
        rect: Rect,
        is_focused: bool,
        colors: &Colors,
        shm: &WlShm,
        compositor: &WlCompositor,
        wm_proxy: &RiverWindowManagerV1,
        qh: &QueueHandle<AppData>,
    ) {
        let width = rect.width;
        let height = rect.height;
        if width <= 0 || height <= 0 {
            return;
        }

        let ind = self.indicators.entry(frame_id).or_insert_with(|| {
            let surface = compositor.create_surface(qh, ());
            let shell_surface = wm_proxy.get_shell_surface(&surface, qh, ());
            let node = shell_surface.get_node(qh, ());
            EmptyFrameIndicator {
                surface,
                shell_surface,
                node,
                buffer: None,
                pool: None,
                last_width: 0,
                last_height: 0,
                last_focused: false,
            }
        });

        let needs_redraw =
            ind.last_width != width || ind.last_height != height || ind.last_focused != is_focused;

        if needs_redraw {
            if let Some(buf) = ind.buffer.take() {
                buf.destroy();
            }
            if let Some(pool) = ind.pool.take() {
                pool.destroy();
            }

            let stride = width * 4;
            let size = stride * height;

            let fd = match create_shm_file(size as usize) {
                Ok(fd) => fd,
                Err(e) => {
                    log::error!("Failed to create shm file for empty frame: {e}");
                    return;
                }
            };

            let map = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    size as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd.as_fd().as_raw_fd(),
                    0,
                )
            };
            if map == libc::MAP_FAILED {
                return;
            }

            let pixels = unsafe {
                std::slice::from_raw_parts_mut(map as *mut u32, (width * height) as usize)
            };

            // Draw border with a barely-visible interior fill.
            // The fill must be non-transparent (alpha > 0) so the surface
            // receives pointer input events (Wayland ignores fully transparent areas).
            let border_w = 2usize;
            let color = if is_focused {
                colors.empty_focused
            } else {
                colors.empty_unfocused
            };
            // 0x01000000 = alpha=1 (out of 255), practically invisible but receives input
            let fill = 0x01000000u32;
            let w = width as usize;
            let h = height as usize;
            let radius = 6usize;
            for y in 0..h {
                for x in 0..w {
                    // Round all four corners
                    let in_corner = (x < radius && y < radius && !in_rounded_corner(x, y, radius))
                        || (w - 1 - x < radius
                            && y < radius
                            && !in_rounded_corner(w - 1 - x, y, radius))
                        || (x < radius
                            && h - 1 - y < radius
                            && !in_rounded_corner(x, h - 1 - y, radius))
                        || (w - 1 - x < radius
                            && h - 1 - y < radius
                            && !in_rounded_corner(w - 1 - x, h - 1 - y, radius));
                    if in_corner {
                        pixels[y * w + x] = 0x00000000;
                        continue;
                    }
                    let on_border = y < border_w
                        || y >= h.saturating_sub(border_w)
                        || x < border_w
                        || x >= w.saturating_sub(border_w);
                    pixels[y * w + x] = if on_border { color } else { fill };
                }
            }

            unsafe {
                libc::munmap(map, size as usize);
            }

            let pool = shm.create_pool(fd.as_fd(), size, qh, ());
            let buffer =
                pool.create_buffer(0, width, height, stride, wl_shm::Format::Argb8888, qh, ());

            ind.surface.attach(Some(&buffer), 0, 0);
            ind.surface.damage_buffer(0, 0, width, height);

            ind.buffer = Some(buffer);
            ind.pool = Some(pool);
            ind.last_width = width;
            ind.last_height = height;
            ind.last_focused = is_focused;
        }

        ind.node.set_position(rect.x, rect.y);
        ind.node.place_top();
        ind.shell_surface.sync_next_commit();
        ind.surface.commit();
    }

    /// Remove indicators for frames that no longer exist or are no longer empty.
    pub fn cleanup(&mut self, empty_frame_ids: &[FrameId]) {
        let to_remove: Vec<FrameId> = self
            .indicators
            .keys()
            .filter(|id| !empty_frame_ids.contains(id))
            .copied()
            .collect();
        for id in to_remove {
            if let Some(ind) = self.indicators.remove(&id) {
                if let Some(buf) = ind.buffer {
                    buf.destroy();
                }
                if let Some(pool) = ind.pool {
                    pool.destroy();
                }
                ind.node.destroy();
                ind.shell_surface.destroy();
                ind.surface.destroy();
            }
        }
    }
}

fn compute_hash(frame: &Frame, is_focused: bool, width: i32) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    frame.active_tab.hash(&mut hasher);
    frame.windows.len().hash(&mut hasher);
    is_focused.hash(&mut hasher);
    width.hash(&mut hasher);
    for w in &frame.windows {
        w.window_id.hash(&mut hasher);
        w.title.hash(&mut hasher);
        w.app_id.hash(&mut hasher);
    }
    hasher.finish()
}

fn bound_tabs_hash(bound_tabs: &[bool]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bound_tabs.hash(&mut hasher);
    hasher.finish()
}

/// Gradient between two ARGB colors for the focused active tab.
/// `local_x` is the pixel offset within the tab, `tab_w` is the tab width.
/// Uses a quadratic curve so the start color dominates (~65/35 bias).
fn gradient_color(local_x: usize, tab_w: usize, start: u32, end: u32) -> u32 {
    let r0 = ((start >> 16) & 0xFF) as f32;
    let g0 = ((start >> 8) & 0xFF) as f32;
    let b0 = (start & 0xFF) as f32;
    let r1 = ((end >> 16) & 0xFF) as f32;
    let g1 = ((end >> 8) & 0xFF) as f32;
    let b1 = (end & 0xFF) as f32;

    let t = if tab_w <= 1 {
        0.0
    } else {
        let linear = local_x as f32 / (tab_w - 1) as f32;
        (linear * linear).min(1.0)
    };
    let r = (r0 + (r1 - r0) * t) as u32;
    let g = (g0 + (g1 - g0) * t) as u32;
    let b = (b0 + (b1 - b0) * t) as u32;
    0xFF000000 | (r << 16) | (g << 8) | b
}

/// Lighten an ARGB8888 color by blending toward white.
fn lighten(color: u32, amount: u8) -> u32 {
    let a = (color >> 24) & 0xFF;
    let r = (color >> 16) & 0xFF;
    let g = (color >> 8) & 0xFF;
    let b = color & 0xFF;
    let amt = amount as u32;
    let r = (r + (255 - r) * amt / 255).min(255);
    let g = (g + (255 - g) * amt / 255).min(255);
    let b = (b + (255 - b) * amt / 255).min(255);
    (a << 24) | (r << 16) | (g << 8) | b
}

/// Draw the tab bar pixels.
#[allow(clippy::too_many_arguments)]
fn draw_tab_bar_pixels(
    pixels: &mut [u32],
    width: usize,
    height: usize,
    frame: &Frame,
    is_focused: bool,
    bound_tabs: &[bool],
    hovered_tab: Option<usize>,
    colors: &Colors,
) {
    let num_tabs = frame.windows.len();
    if num_tabs == 0 {
        pixels.fill(0x00000000);
        return;
    }

    // Start fully transparent — gaps between tabs will show through
    pixels.fill(0x00000000);

    let radius = (height / 6).max(2);
    // Gap between adjacent tabs (half the radius, at least 1 pixel)
    let gap = if num_tabs > 1 { (radius / 2).max(1) } else { 0 };

    // Compute tab regions: distribute width evenly with gaps between tabs
    let total_gaps = if num_tabs > 1 {
        gap * (num_tabs - 1)
    } else {
        0
    };
    let usable = width.saturating_sub(total_gaps);
    let base_tab_w = usable / num_tabs;

    for tab_idx in 0..num_tabs {
        let is_active = tab_idx == frame.active_tab;
        let is_hovered = hovered_tab == Some(tab_idx) && !is_active;

        // Determine gradient endpoints or flat color for this tab
        let grad = if is_active && is_focused {
            match (colors.tab_gradient_start, colors.tab_gradient_end) {
                (Some(s), Some(e)) => Some((s, e)),
                _ => None,
            }
        } else if is_active {
            // Unfocused active tab
            match (
                colors.tab_active_gradient_start,
                colors.tab_active_gradient_end,
            ) {
                (Some(s), Some(e)) => Some((s, e)),
                _ => None,
            }
        } else {
            // Inactive tabs
            let base = match (
                colors.tab_inactive_gradient_start,
                colors.tab_inactive_gradient_end,
            ) {
                (Some(s), Some(e)) => Some((s, e)),
                _ => None,
            };
            if is_hovered {
                base.map(|(s, e)| (lighten(s, 40), lighten(e, 40)))
            } else {
                base
            }
        };

        let flat_bg = if is_active && is_focused {
            colors.tab_focused_active
        } else if is_active {
            colors.tab_active
        } else if is_hovered {
            lighten(colors.tab_inactive, 40)
        } else {
            colors.tab_inactive
        };

        let x_start = (tab_idx * (base_tab_w + gap)).min(width);
        let x_end = if tab_idx == num_tabs - 1 {
            width
        } else {
            (x_start + base_tab_w).min(width)
        };
        let tab_w = x_end.saturating_sub(x_start);
        if tab_w == 0 {
            continue;
        }

        for y in 0..height {
            for x in x_start..x_end {
                // Round top corners of every tab
                let local_left = x - x_start;
                let local_right = x_end - 1 - x;
                let in_corner = (local_left < radius
                    && y < radius
                    && !in_rounded_corner(local_left, y, radius))
                    || (local_right < radius
                        && y < radius
                        && !in_rounded_corner(local_right, y, radius));
                if in_corner {
                    continue; // already transparent
                }

                let color = if y >= height - 2 && is_active {
                    if is_focused {
                        colors.tab_underline_focused
                    } else {
                        colors.tab_underline_unfocused
                    }
                } else if let Some((start, end)) = grad {
                    gradient_color(local_left, tab_w, start, end)
                } else {
                    flat_bg
                };
                pixels[y * width + x] = color;
            }
        }

        // Draw title text (with binding indicator)
        if let Some(win_ref) = frame.windows.get(tab_idx) {
            let base_title = if win_ref.title.is_empty() {
                &win_ref.app_id
            } else {
                &win_ref.title
            };
            let title = if bound_tabs.get(tab_idx).copied().unwrap_or(false) {
                format!("⊙ {base_title}")
            } else {
                base_title.to_string()
            };
            let title = &title;
            let text_color = if is_active {
                colors.tab_text_active
            } else if is_hovered {
                lighten(colors.tab_text_inactive, 60)
            } else {
                colors.tab_text_inactive
            };
            let padding = 4 * height / TAB_BAR_HEIGHT as usize;
            draw_text(
                pixels,
                width,
                height,
                x_start + padding,
                padding,
                title,
                text_color,
                x_end.saturating_sub(padding),
            );
        }
    }
}

// ── Font rendering via Cairo + Pango (same stack as waybar/GTK) ──────────

/// Render text using cairo+pango for identical quality to waybar.
#[allow(clippy::too_many_arguments)]
fn draw_text(
    pixels: &mut [u32],
    stride: usize,
    height: usize,
    x0: usize,
    _y0: usize,
    text: &str,
    color: u32,
    x_max: usize,
) {
    if x_max <= x0 || height == 0 {
        return;
    }
    let width = x_max - x0;

    let color_r = ((color >> 16) & 0xFF) as f64 / 255.0;
    let color_g = ((color >> 8) & 0xFF) as f64 / 255.0;
    let color_b = (color & 0xFF) as f64 / 255.0;

    // Create a cairo image surface backed by our pixel buffer region
    // We render into a temporary buffer then copy to the right position
    let mut surface =
        match cairo::ImageSurface::create(cairo::Format::ARgb32, width as i32, height as i32) {
            Ok(s) => s,
            Err(_) => return,
        };
    let cairo_stride = surface.stride() as usize;

    let cr = match cairo::Context::new(&surface) {
        Ok(c) => c,
        Err(_) => return,
    };

    // Set up pango layout with font size in pixels (not points)
    let layout = pangocairo::functions::create_layout(&cr);
    let font_size_px = (height as f64 * 0.58).max(10.0);
    let mut font_desc = pango::FontDescription::from_string("Noto Sans Bold");
    font_desc.set_absolute_size(font_size_px * pango::SCALE as f64);
    layout.set_font_description(Some(&font_desc));
    layout.set_text(text);
    layout.set_width(width as i32 * pango::SCALE);
    layout.set_ellipsize(pango::EllipsizeMode::End);
    layout.set_single_paragraph_mode(true);

    // Vertically center
    let (_, text_height) = layout.pixel_size();
    let y_offset = ((height as i32 - text_height) / 2).max(0) as f64;

    cr.move_to(0.0, y_offset);
    cr.set_source_rgb(color_r, color_g, color_b);
    pangocairo::functions::show_layout(&cr, &layout);

    drop(cr);

    // Copy cairo buffer to our pixel buffer
    let surface_data = match surface.data() {
        Ok(d) => d,
        Err(_) => return,
    };

    for row in 0..height {
        for col in 0..width {
            let src_offset = row * cairo_stride + col * 4;
            if src_offset + 3 >= surface_data.len() {
                continue;
            }
            // Cairo uses native-endian ARGB (on little-endian: BGRA in memory)
            let b = surface_data[src_offset] as u32;
            let g = surface_data[src_offset + 1] as u32;
            let r = surface_data[src_offset + 2] as u32;
            let a = surface_data[src_offset + 3] as u32;

            if a == 0 {
                continue;
            }

            let dst_x = x0 + col;
            let dst_y = row;
            if dst_x >= stride || dst_y >= pixels.len() / stride {
                continue;
            }

            // Alpha blend premultiplied Cairo ARgb32 onto existing background:
            // Cairo's (r, g, b) are already premultiplied by alpha.
            let alpha = a as f32 / 255.0;
            let inv_alpha = 1.0 - alpha;
            let bg = pixels[dst_y * stride + dst_x];
            let bg_a = ((bg >> 24) & 0xFF) as f32;
            let bg_r = ((bg >> 16) & 0xFF) as f32;
            let bg_g = ((bg >> 8) & 0xFF) as f32;
            let bg_b = (bg & 0xFF) as f32;

            let out_a = (a as f32 + bg_a * inv_alpha).round() as u32;
            let out_r = (r as f32 + bg_r * inv_alpha).round() as u32;
            let out_g = (g as f32 + bg_g * inv_alpha).round() as u32;
            let out_b = (b as f32 + bg_b * inv_alpha).round() as u32;

            pixels[dst_y * stride + dst_x] = (out_a.min(255) << 24)
                | (out_r.min(255) << 16)
                | (out_g.min(255) << 8)
                | out_b.min(255);
        }
    }
}

/// Padding around the label text inside its backdrop pill.
const LABEL_PAD_X: i32 = 10;
const LABEL_PAD_Y: i32 = 5;
const LABEL_PAD_RADIUS: i32 = 5;

/// Draw `text` centered in a `w` x `h` premultiplied-ARGB buffer, over a
/// rounded `backdrop` pill that makes it readable against whatever window
/// content shows through the translucent overlay.
///
/// Unlike [`draw_text`] this keeps the rest of the destination translucent: the
/// glyphs are composited source-over in premultiplied space, so only the pill
/// is denser and the box as a whole stays see-through.
fn draw_centered_label(
    pixels: &mut [u32],
    w: usize,
    h: usize,
    text: &str,
    color: u32,
    backdrop: u32,
) {
    // Below this the box is too small for a legible label; leave it blank.
    if w < 40 || h < 16 {
        return;
    }

    let text_r = ((color >> 16) & 0xFF) as f32;
    let text_g = ((color >> 8) & 0xFF) as f32;
    let text_b = (color & 0xFF) as f32;

    let mut surface = match cairo::ImageSurface::create(cairo::Format::ARgb32, w as i32, h as i32) {
        Ok(s) => s,
        Err(_) => return,
    };
    let cairo_stride = surface.stride() as usize;

    let Ok(cr) = cairo::Context::new(&surface) else {
        return;
    };

    let layout = pangocairo::functions::create_layout(&cr);
    let font_size_px = (h as f64 * 0.12).clamp(12.0, 20.0);
    let mut font_desc = pango::FontDescription::from_string("Noto Sans Bold");
    font_desc.set_absolute_size(font_size_px * pango::SCALE as f64);
    layout.set_font_description(Some(&font_desc));
    layout.set_text(text);
    layout.set_single_paragraph_mode(true);

    // Measure unconstrained first: with a width set, the layout's logical
    // extents span the whole box and tell us nothing about the ink width.
    let (text_width, text_height) = layout.pixel_size();

    layout.set_width(w as i32 * pango::SCALE);
    layout.set_alignment(pango::Alignment::Center);
    layout.set_ellipsize(pango::EllipsizeMode::End);

    fill_label_backdrop(pixels, w, h, text_width, text_height, backdrop);

    cr.move_to(0.0, ((h as i32 - text_height) / 2).max(0) as f64);
    cr.set_source_rgb(
        text_r as f64 / 255.0,
        text_g as f64 / 255.0,
        text_b as f64 / 255.0,
    );
    pangocairo::functions::show_layout(&cr, &layout);
    drop(cr);

    let Ok(data) = surface.data() else { return };

    for row in 0..h {
        for col in 0..w {
            let src = row * cairo_stride + col * 4;
            if src + 3 >= data.len() {
                continue;
            }
            // Cairo ARGB32 is native-endian, i.e. BGRA in memory here.
            let coverage = data[src + 3] as f32 / 255.0;
            if coverage <= 0.0 {
                continue;
            }

            let dst = pixels[row * w + col];
            let inv = 1.0 - coverage;
            let blend = |src_c: f32, dst_c: u32| {
                (src_c * coverage + dst_c as f32 * inv).round().min(255.0) as u32
            };
            let a = (coverage * 255.0 + ((dst >> 24) & 0xFF) as f32 * inv)
                .round()
                .min(255.0) as u32;

            pixels[row * w + col] = (a << 24)
                | (blend(text_r, (dst >> 16) & 0xFF) << 16)
                | (blend(text_g, (dst >> 8) & 0xFF) << 8)
                | blend(text_b, dst & 0xFF);
        }
    }
}

/// Paint the rounded pill that sits behind a drag-preview label.
fn fill_label_backdrop(
    pixels: &mut [u32],
    w: usize,
    h: usize,
    text_width: i32,
    text_height: i32,
    backdrop: u32,
) {
    let pill_w = (text_width + LABEL_PAD_X * 2).min(w as i32);
    let pill_h = (text_height + LABEL_PAD_Y * 2).min(h as i32);
    if pill_w <= 0 || pill_h <= 0 {
        return;
    }
    let x0 = (w as i32 - pill_w) / 2;
    let y0 = (h as i32 - pill_h) / 2;
    let radius = LABEL_PAD_RADIUS.min(pill_w / 2).min(pill_h / 2);

    for row in 0..pill_h {
        for col in 0..pill_w {
            // Round the corners: outside the corner circle, leave the pixel be.
            let dx = (radius - col).max(col - (pill_w - 1 - radius)).max(0);
            let dy = (radius - row).max(row - (pill_h - 1 - radius)).max(0);
            if dx * dx + dy * dy > radius * radius {
                continue;
            }
            let (x, y) = (x0 + col, y0 + row);
            if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
                continue;
            }
            pixels[y as usize * w + x as usize] = backdrop;
        }
    }
}

// ── Drag preview overlay ─────────────────────────────────────────────────

/// Premultiply a straight-alpha ARGB8888 pixel for Wayland `wl_shm::Format::Argb8888`.
fn premultiply_argb(argb: u32) -> u32 {
    let a = (argb >> 24) & 0xFF;
    let r = (((argb >> 16) & 0xFF) * a + 127) / 255;
    let g = (((argb >> 8) & 0xFF) * a + 127) / 255;
    let b = ((argb & 0xFF) * a + 127) / 255;
    (a << 24) | (r << 16) | (g << 8) | b
}

/// Visual overlay showing drop zones during window drag.
#[derive(Debug, Default)]
pub struct DragPreview {
    surface: Option<WlSurface>,
    shell_surface: Option<RiverShellSurfaceV1>,
    node: Option<RiverNodeV1>,
    buffer: Option<WlBuffer>,
    pool: Option<WlShmPool>,
    visible: bool,
    last_rect: Option<Rect>,
    last_zone_label: &'static str,
}

impl Drop for DragPreview {
    fn drop(&mut self) {
        if let Some(buf) = self.buffer.take() {
            buf.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        if let Some(node) = self.node.take() {
            node.destroy();
        }
        if let Some(ss) = self.shell_surface.take() {
            ss.destroy();
        }
        if let Some(s) = self.surface.take() {
            s.destroy();
        }
    }
}

/// Straight-alpha ARGB colors for preview zones (premultiplied when rendered).
const PREVIEW_TAB: u32 = 0x4089b4fa; // blue, semi-transparent
const PREVIEW_SPLIT: u32 = 0x40a6e3a1; // green, semi-transparent
const PREVIEW_SWAP: u32 = 0x40fab387; // peach, semi-transparent
const PREVIEW_TAB_BORDER: u32 = 0x8089b4fa;
const PREVIEW_SPLIT_BORDER: u32 = 0x80a6e3a1;
const PREVIEW_SWAP_BORDER: u32 = 0x80fab387;
/// Same hue as the zone fill but far less see-through, so the label reads no
/// matter what window content is behind the overlay.
const PREVIEW_TAB_LABEL_BG: u32 = 0xd889b4fa;
const PREVIEW_SPLIT_LABEL_BG: u32 = 0xd8a6e3a1;
const PREVIEW_SWAP_LABEL_BG: u32 = 0xd8fab387;
/// Label color: dark enough to read on all three (light) zone tints.
const PREVIEW_LABEL: u32 = 0x11111b;

impl DragPreview {
    /// Draw the overlay over `area` — the region the drop will actually
    /// occupy, as computed by [`crate::pointer_ops::DropZone::preview_rect`].
    /// `zone` only picks the color here.
    pub fn show(
        &mut self,
        area: &Rect,
        zone: &crate::pointer_ops::DropZone,
        compositor: &WlCompositor,
        wm_proxy: &RiverWindowManagerV1,
        shm: &WlShm,
        qh: &QueueHandle<crate::wm::AppData>,
    ) {
        use crate::pointer_ops::DropZone;

        let (px, py, pw, ph) = (area.x, area.y, area.width, area.height);
        if pw <= 0 || ph <= 0 {
            return;
        }

        let label = zone.label();
        if self.visible && self.last_rect == Some(*area) && self.last_zone_label == label {
            if let Some(ref node) = self.node {
                node.place_top();
            }
            return;
        }

        // Create surface if needed (with empty input region so it never steals clicks)
        if self.surface.is_none() {
            let surface = compositor.create_surface(qh, ());
            let empty_region = compositor.create_region(qh, ());
            surface.set_input_region(Some(&empty_region));
            empty_region.destroy();
            let shell_surface = wm_proxy.get_shell_surface(&surface, qh, ());
            let node = shell_surface.get_node(qh, ());
            self.surface = Some(surface);
            self.shell_surface = Some(shell_surface);
            self.node = Some(node);
        }

        let (color, border, label_bg) = match zone {
            DropZone::Tab => (
                premultiply_argb(PREVIEW_TAB),
                premultiply_argb(PREVIEW_TAB_BORDER),
                premultiply_argb(PREVIEW_TAB_LABEL_BG),
            ),
            DropZone::Swap => (
                premultiply_argb(PREVIEW_SWAP),
                premultiply_argb(PREVIEW_SWAP_BORDER),
                premultiply_argb(PREVIEW_SWAP_LABEL_BG),
            ),
            _ => (
                premultiply_argb(PREVIEW_SPLIT),
                premultiply_argb(PREVIEW_SPLIT_BORDER),
                premultiply_argb(PREVIEW_SPLIT_LABEL_BG),
            ),
        };

        // Destroy old buffer
        if let Some(buf) = self.buffer.take() {
            buf.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }

        let Some(stride) = pw.checked_mul(4) else {
            return;
        };
        let Some(size) = stride.checked_mul(ph) else {
            return;
        };
        let fd = match create_shm_file(size as usize) {
            Ok(fd) => fd,
            Err(_) => return,
        };

        let map = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_fd().as_raw_fd(),
                0,
            )
        };
        if map == libc::MAP_FAILED {
            return;
        }

        let pixels = unsafe { std::slice::from_raw_parts_mut(map as *mut u32, (pw * ph) as usize) };

        // Draw the preview: filled area with border
        let w = pw as usize;
        let h = ph as usize;
        let bw = 2usize;
        for y in 0..h {
            for x in 0..w {
                let on_border = y < bw
                    || y >= h.saturating_sub(bw)
                    || x < bw
                    || x >= w.saturating_sub(bw);
                pixels[y * w + x] = if on_border { border } else { color };
            }
        }

        draw_centered_label(pixels, w, h, label, PREVIEW_LABEL, label_bg);

        unsafe {
            libc::munmap(map, size as usize);
        }

        let pool = shm.create_pool(fd.as_fd(), size, qh, ());
        let buffer = pool.create_buffer(0, pw, ph, stride, wl_shm::Format::Argb8888, qh, ());

        if let Some(ref surface) = self.surface {
            surface.attach(Some(&buffer), 0, 0);
            surface.damage_buffer(0, 0, pw, ph);
        }
        if let Some(ref ss) = self.shell_surface {
            ss.sync_next_commit();
        }
        if let Some(ref surface) = self.surface {
            surface.commit();
        }
        if let Some(ref node) = self.node {
            node.set_position(px, py);
            node.place_top();
        }

        self.buffer = Some(buffer);
        self.pool = Some(pool);
        self.visible = true;
        self.last_rect = Some(*area);
        self.last_zone_label = label;
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        // Attach null buffer to hide and free SHM resources
        if let Some(ref surface) = self.surface {
            surface.attach(None, 0, 0);
        }
        if let Some(ref ss) = self.shell_surface {
            ss.sync_next_commit();
        }
        if let Some(ref surface) = self.surface {
            surface.commit();
        }
        if let Some(buf) = self.buffer.take() {
            buf.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        self.visible = false;
        self.last_rect = None;
        self.last_zone_label = "";
    }
}

// ── Resize boundary highlight ────────────────────────────────────────────

/// Visual overlay highlighting the split boundary being resized.
#[derive(Debug, Default)]
pub struct ResizeHighlight {
    surface: Option<WlSurface>,
    shell_surface: Option<RiverShellSurfaceV1>,
    node: Option<RiverNodeV1>,
    buffer: Option<WlBuffer>,
    pool: Option<WlShmPool>,
    visible: bool,
    last_geom: Option<(i32, i32, i32, i32)>,
    last_color: u32,
}

impl Drop for ResizeHighlight {
    fn drop(&mut self) {
        if let Some(buf) = self.buffer.take() {
            buf.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        if let Some(node) = self.node.take() {
            node.destroy();
        }
        if let Some(ss) = self.shell_surface.take() {
            ss.destroy();
        }
        if let Some(s) = self.surface.take() {
            s.destroy();
        }
    }
}

impl ResizeHighlight {
    /// Show the resize highlight at a specific boundary position.
    /// `orientation` determines if the line is horizontal or vertical.
    /// `boundary_pos` is the coordinate of the boundary (x for H, y for V).
    /// `area` is the full workspace area to determine the line's extent.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        orientation: &crate::layout::Orientation,
        boundary_pos: i32,
        area: &Rect,
        color: u32,
        thickness: i32,
        compositor: &WlCompositor,
        wm_proxy: &RiverWindowManagerV1,
        shm: &WlShm,
        qh: &QueueHandle<crate::wm::AppData>,
    ) {
        use crate::layout::Orientation;

        let (px, py, pw, ph) = match orientation {
            Orientation::Horizontal => {
                (boundary_pos - thickness / 2, area.y, thickness, area.height)
            }
            Orientation::Vertical => (area.x, boundary_pos - thickness / 2, area.width, thickness),
        };

        if pw <= 0 || ph <= 0 {
            return;
        }

        let premul_color = premultiply_argb(color);
        let needs_redraw = !self.visible
            || self.buffer.is_none()
            || self.last_geom.is_none_or(|(_, _, lw, lh)| lw != pw || lh != ph)
            || self.last_color != premul_color;
        let moved =
            !self.visible || self.last_geom.is_none_or(|(lx, ly, _, _)| lx != px || ly != py);

        if !needs_redraw && !moved {
            if let Some(ref node) = self.node {
                node.place_top();
            }
            return;
        }

        if self.surface.is_none() {
            let surface = compositor.create_surface(qh, ());
            let empty_region = compositor.create_region(qh, ());
            surface.set_input_region(Some(&empty_region));
            empty_region.destroy();
            let shell_surface = wm_proxy.get_shell_surface(&surface, qh, ());
            let node = shell_surface.get_node(qh, ());
            self.surface = Some(surface);
            self.shell_surface = Some(shell_surface);
            self.node = Some(node);
        }

        if needs_redraw {
            // Destroy old buffer
            if let Some(buf) = self.buffer.take() {
                buf.destroy();
            }
            if let Some(pool) = self.pool.take() {
                pool.destroy();
            }

            let Some(stride) = pw.checked_mul(4) else {
                return;
            };
            let Some(size) = stride.checked_mul(ph) else {
                return;
            };
            let fd = match create_shm_file(size as usize) {
                Ok(fd) => fd,
                Err(_) => return,
            };

            let map = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    size as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd.as_fd().as_raw_fd(),
                    0,
                )
            };
            if map == libc::MAP_FAILED {
                return;
            }

            let pixels =
                unsafe { std::slice::from_raw_parts_mut(map as *mut u32, (pw * ph) as usize) };
            pixels.fill(premul_color);

            unsafe {
                libc::munmap(map, size as usize);
            }

            let pool = shm.create_pool(fd.as_fd(), size, qh, ());
            let buffer = pool.create_buffer(0, pw, ph, stride, wl_shm::Format::Argb8888, qh, ());

            if let Some(ref surface) = self.surface {
                surface.attach(Some(&buffer), 0, 0);
                surface.damage_buffer(0, 0, pw, ph);
            }
            self.buffer = Some(buffer);
            self.pool = Some(pool);
            self.last_color = premul_color;
        }

        if let Some(ref node) = self.node {
            if moved {
                node.set_position(px, py);
            }
            node.place_top();
        }
        if let Some(ref ss) = self.shell_surface {
            ss.sync_next_commit();
        }
        if let Some(ref surface) = self.surface {
            surface.commit();
        }

        self.last_geom = Some((px, py, pw, ph));
        self.visible = true;
    }

    pub fn hide(&mut self) {
        if !self.visible {
            return;
        }
        if let Some(ref surface) = self.surface {
            surface.attach(None, 0, 0);
        }
        if let Some(ref ss) = self.shell_surface {
            ss.sync_next_commit();
        }
        if let Some(ref surface) = self.surface {
            surface.commit();
        }
        if let Some(buf) = self.buffer.take() {
            buf.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        self.visible = false;
        self.last_geom = None;
    }
}

// ── Resize window-size overlay ───────────────────────────────────────────

const SIZE_BADGE_FONT_PX: f64 = 16.0;
const SIZE_BADGE_PAD_X: f64 = 14.0;
const SIZE_BADGE_PAD_Y: f64 = 8.0;
const SIZE_BADGE_RADIUS: f64 = 8.0;
const SIZE_BADGE_BORDER: f64 = 2.0;
const SIZE_BADGE_BG_ALPHA: f64 = 0.88;
const SIZE_BADGE_BORDER_ALPHA: f64 = 0.95;

/// Format logical window dimensions for the resize overlay badge.
pub fn format_window_size(width: i32, height: i32) -> String {
    format!("{} × {}", width.max(0), height.max(0))
}

/// Pure rendered ARGB8888 (premultiplied) pixel buffer for a size badge.
pub(crate) struct RenderedSizeBadge {
    pub logical_width: i32,
    pub logical_height: i32,
    pub buffer_width: i32,
    pub buffer_height: i32,
    pub buffer_scale: i32,
    pub bytes: Vec<u8>,
}

fn add_rounded_rect_path(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, radius: f64) {
    let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -90.0 * deg, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, 90.0 * deg);
    cr.arc(x + r, y + h - r, r, 90.0 * deg, 180.0 * deg);
    cr.arc(x + r, y + r, r, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}

/// Render a rounded size-indicator pill (e.g. `"1280 × 720"`) into a
/// premultiplied ARGB8888 buffer suitable for `wl_shm`.
pub(crate) fn render_size_badge(
    text: &str,
    fractional_scale: f64,
    use_viewporter: bool,
    bg_color: u32,
    border_color: u32,
    text_color: u32,
) -> Option<RenderedSizeBadge> {
    let mut font_desc = pango::FontDescription::from_string("Noto Sans Bold");
    font_desc.set_absolute_size(SIZE_BADGE_FONT_PX * pango::SCALE as f64);

    // Measure text in logical pixels on a scratch 1×1 surface first.
    let (text_w, text_h) = {
        let scratch = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).ok()?;
        let cr = cairo::Context::new(&scratch).ok()?;
        let layout = pangocairo::functions::create_layout(&cr);
        layout.set_font_description(Some(&font_desc));
        layout.set_text(text);
        layout.set_single_paragraph_mode(true);
        layout.pixel_size()
    };

    let logical_w = (text_w + (SIZE_BADGE_PAD_X * 2.0).round() as i32).max(1);
    let logical_h = (text_h + (SIZE_BADGE_PAD_Y * 2.0).round() as i32).max(1);

    let (buffer_width, buffer_height, buffer_scale) = if use_viewporter {
        let scale = fractional_scale.max(1.0);
        (
            (logical_w as f64 * scale).round().max(1.0) as i32,
            (logical_h as f64 * scale).round().max(1.0) as i32,
            1,
        )
    } else {
        // Without wp_viewporter, Wayland requires buffer dimensions to be an
        // exact multiple of wl_surface.set_buffer_scale.
        let int_scale = fractional_scale.ceil().max(1.0) as i32;
        (logical_w * int_scale, logical_h * int_scale, int_scale)
    };

    let mut surface =
        cairo::ImageSurface::create(cairo::Format::ARgb32, buffer_width, buffer_height).ok()?;
    let cairo_stride = surface.stride() as usize;

    {
        let cr = cairo::Context::new(&surface).ok()?;
        cr.scale(
            buffer_width as f64 / logical_w as f64,
            buffer_height as f64 / logical_h as f64,
        );

        let inset = SIZE_BADGE_BORDER / 2.0;
        let rw = (logical_w as f64 - SIZE_BADGE_BORDER).max(1.0);
        let rh = (logical_h as f64 - SIZE_BADGE_BORDER).max(1.0);
        add_rounded_rect_path(&cr, inset, inset, rw, rh, SIZE_BADGE_RADIUS);

        let bg_r = ((bg_color >> 16) & 0xFF) as f64 / 255.0;
        let bg_g = ((bg_color >> 8) & 0xFF) as f64 / 255.0;
        let bg_b = (bg_color & 0xFF) as f64 / 255.0;
        cr.set_source_rgba(bg_r, bg_g, bg_b, SIZE_BADGE_BG_ALPHA);
        let _ = cr.fill_preserve();

        let br = ((border_color >> 16) & 0xFF) as f64 / 255.0;
        let bg = ((border_color >> 8) & 0xFF) as f64 / 255.0;
        let bb = (border_color & 0xFF) as f64 / 255.0;
        cr.set_source_rgba(br, bg, bb, SIZE_BADGE_BORDER_ALPHA);
        cr.set_line_width(SIZE_BADGE_BORDER);
        let _ = cr.stroke();

        let layout = pangocairo::functions::create_layout(&cr);
        layout.set_font_description(Some(&font_desc));
        layout.set_text(text);
        layout.set_single_paragraph_mode(true);
        let (lw, lh) = layout.pixel_size();
        let tx = ((logical_w as f64 - lw as f64) / 2.0).max(0.0);
        let ty = ((logical_h as f64 - lh as f64) / 2.0).max(0.0);

        let tr = ((text_color >> 16) & 0xFF) as f64 / 255.0;
        let tg = ((text_color >> 8) & 0xFF) as f64 / 255.0;
        let tb = (text_color & 0xFF) as f64 / 255.0;
        cr.move_to(tx, ty);
        cr.set_source_rgba(tr, tg, tb, 1.0);
        pangocairo::functions::show_layout(&cr, &layout);
    }

    let data = surface.data().ok()?;
    let dst_stride = (buffer_width * 4) as usize;
    let mut bytes = vec![0u8; dst_stride * buffer_height as usize];
    for row in 0..buffer_height as usize {
        let src_start = row * cairo_stride;
        let dst_start = row * dst_stride;
        bytes[dst_start..dst_start + dst_stride]
            .copy_from_slice(&data[src_start..src_start + dst_stride]);
    }

    Some(RenderedSizeBadge {
        logical_width: logical_w,
        logical_height: logical_h,
        buffer_width,
        buffer_height,
        buffer_scale,
        bytes,
    })
}

/// Clamp a centered badge position inside `bounds` so small edge frames don't
/// push the pill off-screen.
pub(crate) fn clamp_badge_position(
    anchor: Rect,
    bounds: Rect,
    badge_width: i32,
    badge_height: i32,
) -> (i32, i32) {
    let raw_x = anchor.x + (anchor.width - badge_width) / 2;
    let raw_y = anchor.y + (anchor.height - badge_height) / 2;
    let max_x = (bounds.x + bounds.width - badge_width).max(bounds.x);
    let max_y = (bounds.y + bounds.height - badge_height).max(bounds.y);
    (raw_x.clamp(bounds.x, max_x), raw_y.clamp(bounds.y, max_y))
}

/// A single reusable shell surface displaying a window size pill during resize.
struct ResizeSizeBadge {
    surface: WlSurface,
    shell_surface: RiverShellSurfaceV1,
    node: RiverNodeV1,
    viewport: Option<crate::protocol::wp_viewport::WpViewport>,
    buffer: Option<WlBuffer>,
    pool: Option<WlShmPool>,
    visible: bool,
    last_text: String,
    last_scale_key: i32,
    last_border_color: u32,
    last_bg_color: u32,
    last_text_color: u32,
    logical_width: i32,
    logical_height: i32,
    last_x: i32,
    last_y: i32,
}

impl Drop for ResizeSizeBadge {
    fn drop(&mut self) {
        if let Some(buf) = self.buffer.take() {
            buf.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
        self.node.destroy();
        self.shell_surface.destroy();
        self.surface.destroy();
    }
}

impl std::fmt::Debug for ResizeSizeBadge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResizeSizeBadge")
            .field("visible", &self.visible)
            .field("last_text", &self.last_text)
            .finish()
    }
}

impl ResizeSizeBadge {
    fn new(
        compositor: &WlCompositor,
        wm_proxy: &RiverWindowManagerV1,
        viewporter: Option<&crate::protocol::wp_viewporter::WpViewporter>,
        qh: &QueueHandle<AppData>,
    ) -> Self {
        let surface = compositor.create_surface(qh, ());
        // Empty input region so the overlay never steals pointer focus or clicks.
        let empty_region = compositor.create_region(qh, ());
        surface.set_input_region(Some(&empty_region));
        empty_region.destroy();

        let shell_surface = wm_proxy.get_shell_surface(&surface, qh, ());
        let node = shell_surface.get_node(qh, ());
        let viewport = viewporter.map(|vp| vp.get_viewport(&surface, qh, ()));
        Self {
            surface,
            shell_surface,
            node,
            viewport,
            buffer: None,
            pool: None,
            visible: false,
            last_text: String::new(),
            last_scale_key: 0,
            last_border_color: 0,
            last_bg_color: 0,
            last_text_color: 0,
            logical_width: 0,
            logical_height: 0,
            last_x: i32::MIN,
            last_y: i32::MIN,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show(
        &mut self,
        anchor: Rect,
        bounds: Rect,
        text: &str,
        fractional_scale: f64,
        bg_color: u32,
        border_color: u32,
        text_color: u32,
        shm: &WlShm,
        qh: &QueueHandle<AppData>,
    ) {
        let scale_key = (fractional_scale.max(1.0) * 1000.0).round() as i32;
        let needs_redraw = !self.visible
            || self.buffer.is_none()
            || self.last_text != text
            || self.last_scale_key != scale_key
            || self.last_border_color != border_color
            || self.last_bg_color != bg_color
            || self.last_text_color != text_color;

        if needs_redraw {
            let Some(rendered) = render_size_badge(
                text,
                fractional_scale,
                self.viewport.is_some(),
                bg_color,
                border_color,
                text_color,
            ) else {
                return;
            };

            if let Some(buf) = self.buffer.take() {
                buf.destroy();
            }
            if let Some(pool) = self.pool.take() {
                pool.destroy();
            }

            let size = rendered.bytes.len();
            let fd = match create_shm_file(size) {
                Ok(fd) => fd,
                Err(e) => {
                    log::error!("Failed to create shm file for resize badge: {e}");
                    self.visible = false;
                    return;
                }
            };

            let map = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    size,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    fd.as_fd().as_raw_fd(),
                    0,
                )
            };
            if map == libc::MAP_FAILED {
                log::error!("mmap failed for resize badge");
                self.visible = false;
                return;
            }

            unsafe {
                std::ptr::copy_nonoverlapping(rendered.bytes.as_ptr(), map as *mut u8, size);
                libc::munmap(map, size);
            }

            let stride = rendered.buffer_width * 4;
            let Ok(pool_size) = i32::try_from(size) else {
                log::error!("Resize badge shm buffer too large: {size}");
                self.visible = false;
                return;
            };
            let pool = shm.create_pool(fd.as_fd(), pool_size, qh, ());
            let buffer = pool.create_buffer(
                0,
                rendered.buffer_width,
                rendered.buffer_height,
                stride,
                wl_shm::Format::Argb8888,
                qh,
                (),
            );

            if let Some(ref vp) = self.viewport {
                self.surface.set_buffer_scale(1);
                vp.set_destination(rendered.logical_width, rendered.logical_height);
            } else {
                self.surface.set_buffer_scale(rendered.buffer_scale);
            }

            self.surface.attach(Some(&buffer), 0, 0);
            self.surface
                .damage_buffer(0, 0, rendered.buffer_width, rendered.buffer_height);

            self.buffer = Some(buffer);
            self.pool = Some(pool);
            self.last_text = text.to_string();
            self.last_scale_key = scale_key;
            self.last_border_color = border_color;
            self.last_bg_color = bg_color;
            self.last_text_color = text_color;
            self.logical_width = rendered.logical_width;
            self.logical_height = rendered.logical_height;
        }

        let (px, py) = clamp_badge_position(anchor, bounds, self.logical_width, self.logical_height);
        let moved = !self.visible || px != self.last_x || py != self.last_y;
        self.node.place_top();
        if moved {
            self.node.set_position(px, py);
            self.last_x = px;
            self.last_y = py;
        }
        if needs_redraw || moved {
            self.shell_surface.sync_next_commit();
            self.surface.commit();
        }
        self.visible = true;
    }

    fn hide(&mut self) {
        if !self.visible {
            return;
        }
        self.surface.attach(None, 0, 0);
        self.shell_surface.sync_next_commit();
        self.surface.commit();
        if let Some(buf) = self.buffer.take() {
            buf.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        self.last_x = i32::MIN;
        self.last_y = i32::MIN;
        self.visible = false;
    }
}

/// A frame whose window dimensions should be displayed during resize.
#[derive(Debug, Clone, PartialEq)]
pub struct ResizeSizeTarget {
    pub frame_id: FrameId,
    /// Area to center the pill over (window content area for occupied frames,
    /// full frame rect for empty frames).
    pub anchor: Rect,
    /// Output usable rect to clamp the pill inside.
    pub bounds: Rect,
    /// Window dimensions in logical pixels.
    pub width: i32,
    pub height: i32,
    /// Pill border accent color (ARGB8888).
    pub accent_color: u32,
    /// Output fractional scale for crisp rendering.
    pub fractional_scale: f64,
}

/// Maximum number of idle badge surfaces kept pooled after resize ends.
const MAX_POOLED_SIZE_BADGES: usize = 4;

/// Manages a pool of reusable size-indicator overlays shown during resize.
#[derive(Debug, Default)]
pub struct ResizeSizeManager {
    badges: Vec<ResizeSizeBadge>,
}

impl ResizeSizeManager {
    /// Display one size pill per target and hide any unused pooled pills.
    #[allow(clippy::too_many_arguments)]
    pub fn show_targets(
        &mut self,
        targets: &[ResizeSizeTarget],
        colors: &Colors,
        compositor: &WlCompositor,
        wm_proxy: &RiverWindowManagerV1,
        shm: &WlShm,
        viewporter: Option<&crate::protocol::wp_viewporter::WpViewporter>,
        qh: &QueueHandle<AppData>,
    ) {
        while self.badges.len() < targets.len() {
            self.badges
                .push(ResizeSizeBadge::new(compositor, wm_proxy, viewporter, qh));
        }

        for (badge, target) in self.badges.iter_mut().zip(targets.iter()) {
            let text = format_window_size(target.width, target.height);
            badge.show(
                target.anchor,
                target.bounds,
                &text,
                target.fractional_scale,
                colors.tab_inactive,
                target.accent_color,
                colors.tab_text_active,
                shm,
                qh,
            );
        }

        for badge in &mut self.badges[targets.len()..] {
            badge.hide();
        }
    }

    pub fn hide_all(&mut self) {
        for badge in &mut self.badges {
            badge.hide();
        }
        if self.badges.len() > MAX_POOLED_SIZE_BADGES {
            self.badges.truncate(MAX_POOLED_SIZE_BADGES);
        }
    }
}

fn in_rounded_corner(dx: usize, dy: usize, radius: usize) -> bool {
    let rx = radius as f64 - dx as f64 - 0.5;
    let ry = radius as f64 - dy as f64 - 0.5;
    rx * rx + ry * ry <= (radius as f64) * (radius as f64)
}

fn create_shm_file(size: usize) -> std::io::Result<std::os::fd::OwnedFd> {
    let name = std::ffi::CString::new("notion-river-dec").unwrap();
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
    let ret = unsafe { libc::ftruncate(fd.as_raw_fd(), size as libc::off_t) };
    if ret < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(fd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_window_size_uses_multiplication_sign_and_clamps_negatives() {
        assert_eq!(format_window_size(1280, 720), "1280 × 720");
        assert_eq!(format_window_size(-5, 0), "0 × 0");
    }

    #[test]
    fn render_size_badge_respects_wayland_buffer_scale_and_paints_pill() {
        let bg = 0xff1e1b26;
        let border = 0xffcba6f7;
        let text = 0xfff5f0ff;

        // 1x without viewporter
        let b1 = render_size_badge("1280 × 720", 1.0, false, bg, border, text)
            .expect("badge should render at 1x");
        assert_eq!(b1.buffer_scale, 1);
        assert_eq!(b1.buffer_width, b1.logical_width);
        assert_eq!(b1.buffer_height, b1.logical_height);
        assert_eq!(b1.bytes.len(), (b1.buffer_width * b1.buffer_height * 4) as usize);

        // Rounded corner pixel at (0, 0) must stay transparent (alpha == 0).
        assert_eq!(b1.bytes[3], 0, "top-left corner outside rounded rect should be transparent");

        // Center region must contain non-transparent pixels (pill fill + text).
        let cx = (b1.buffer_width / 2) as usize;
        let cy = (b1.buffer_height / 2) as usize;
        let center_alpha = b1.bytes[(cy * b1.buffer_width as usize + cx) * 4 + 3];
        assert!(center_alpha > 200, "center of pill should be opaque/dense, got alpha={center_alpha}");

        // 1.5x without viewporter must round up to integer scale 2 with exact
        // multiples of buffer_scale so Wayland never raises invalid_size.
        let b15_no_vp = render_size_badge("1280 × 720", 1.5, false, bg, border, text)
            .expect("badge should render at 1.5x without viewporter");
        assert_eq!(b15_no_vp.buffer_scale, 2);
        assert_eq!(b15_no_vp.buffer_width % 2, 0);
        assert_eq!(b15_no_vp.buffer_height % 2, 0);
        assert_eq!(b15_no_vp.buffer_width, b15_no_vp.logical_width * 2);
        assert_eq!(b15_no_vp.buffer_height, b15_no_vp.logical_height * 2);

        // 1.5x with viewporter renders at exact fractional pixel dimensions with scale 1.
        let b15_vp = render_size_badge("1280 × 720", 1.5, true, bg, border, text)
            .expect("badge should render at 1.5x with viewporter");
        assert_eq!(b15_vp.buffer_scale, 1);
        assert_eq!(
            b15_vp.buffer_width,
            (b15_vp.logical_width as f64 * 1.5).round() as i32
        );
    }

    #[test]
    fn clamp_badge_position_keeps_pill_inside_output_bounds() {
        let bounds = Rect::new(0, 0, 1920, 1080);
        // Normal centered case
        let (x, y) = clamp_badge_position(Rect::new(400, 300, 400, 200), bounds, 120, 40);
        assert_eq!((x, y), (540, 380));

        // Tiny frame flush with top-left edge: pill must not go negative
        let (x, y) = clamp_badge_position(Rect::new(0, 0, 40, 20), bounds, 120, 40);
        assert_eq!((x, y), (0, 0));

        // Tiny frame flush with bottom-right edge: pill must stay within bounds
        let (x, y) = clamp_badge_position(Rect::new(1890, 1060, 30, 20), bounds, 120, 40);
        assert_eq!((x, y), (1800, 1040));
    }

    #[test]
    fn premultiply_argb_scales_rgb_by_alpha() {
        assert_eq!(premultiply_argb(0xFF_80_40_20), 0xFF_80_40_20);
        assert_eq!(premultiply_argb(0x00_FF_FF_FF), 0x00_00_00_00);
        let p = premultiply_argb(0x80_FF_80_00);
        assert_eq!((p >> 24) & 0xFF, 0x80);
        assert!(((p >> 16) & 0xFF) <= 0x80);
        assert!(((p >> 8) & 0xFF) <= 0x41);
        assert_eq!(p & 0xFF, 0);
    }

    #[test]
    fn draw_tab_bar_pixels_survives_narrow_width_and_many_tabs() {
        let mut frame = Frame::new();
        for i in 1..=20 {
            frame.add_window(crate::layout::WindowRef {
                window_id: i,
                app_id: "app".into(),
                title: "A Long Window Title".into(),
            });
        }
        let colors = crate::config::AppearanceConfig::default().colors();
        let bound = vec![false; 20];
        let mut pixels = vec![0u32; 8 * 24];
        draw_tab_bar_pixels(&mut pixels, 8, 24, &frame, true, &bound, None, &colors);
    }
}
