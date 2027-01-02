#!/bin/bash
#
# Show a hidden Waybar overlay while the leader modifier is held.
#
# Add to ~/.config/waybar/config.jsonc:
#
# "mode": "overlay",
# "start_hidden": true,
#
# This example ships at
# /usr/share/notion-river/examples/waybar/toggle-viz-on-leader-held.sh

visible=false

while true; do
    while IFS= read -r event; do
        state=$(jq -r '.state // empty' <<< "$event" 2>/dev/null) || continue
        case "$state" in
            pressed) want=true ;;
            released) want=false ;;
            *) continue ;;
        esac
        if [[ "$want" != "$visible" ]]; then
            visible=$want
            pkill -x -USR1 waybar || true
        fi
    done < <(notion-ctl subscribe-modifiers leader 2>/dev/null)
    sleep 1
done
