#!/bin/bash
#
# For the specific example behavior I'm going for, add to ~/.config/waybar/config.jsonc:
#
# "mode": "overlay",
# "start_hidden": true,

notion-ctl subscribe-modifiers leader |
while IFS= read -r event; do
    # XXX: I just realized these two lines are redundant, but they are a useful
    # guide to how to do more interesting stuff
    #
    # type=$(jq -r '.type' <<< "$event")
    # [[ "$type" != "leader" ]] && continue
    pkill -SIGUSR1 waybar
done
