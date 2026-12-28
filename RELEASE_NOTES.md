# notion-river Release Notes

## Summary

<!-- Here goes a general summary of what this release is about -->

## Upgrading

<!-- Here goes notes on how to upgrade from previous versions, including config changes, removed or renamed bindings and actions, and required River versions -->

- **No River version pin required**: `notion-river` negotiates `river-window-management-v1` dynamically and works with any River 0.4.0+ release (including 0.4.x and 0.5.x such as Arch's River 0.5.2). Source builds, the `.deb`, and the `.tar.gz` archive do not need the `vendor/river` submodule; the `.deb` metadata now reflects River 0.4.0+ instead of pinning 0.5.1. The openSUSE Tumbleweed `.rpm` continues to bundle a patched River build because Tumbleweed's official repositories do not package River.

## New Features

<!-- Here goes the main new features and examples or instructions on how to use them -->

## Bug Fixes

<!-- Here goes notable bug fixes that are worth a special mention or explanation -->
