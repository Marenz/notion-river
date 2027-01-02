#!/bin/bash
#
# Show a hidden Waybar overlay while the leader modifier is held.
#
# Add to ~/.config/waybar/config.jsonc:
#
# "mode": "overlay",
# "start_hidden": true,
# "on-sigusr1": "hide",
# "on-sigusr2": "show",
#
# This example ships at
# /usr/share/notion-river/examples/waybar/toggle-viz-on-leader-held.sh

notion-ctl subscribe-modifiers leader |
while IFS= read -r event; do
    state=$(jq -r '.state // empty' <<< "$event" 2>/dev/null) || continue
    case "$state" in
        pressed)
            pkill -x -USR2 waybar || true
            ;;
        released)
            pkill -x -USR1 waybar || true
            ;;
        *) continue ;;
    esac
done
