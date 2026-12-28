---
name: kde-personalization
description: Personalize KDE Plasma 6 look-and-feel, displays, power profile, and user-scoped System Settings without root.
---

Use these tools on systems with KDE Plasma 6 installed. Every change runs as the calling account without root and asks the person first before writing or applying anything.

## Look-and-feel

1. Call `kde_look` with `what` set to overview (default), global themes, color schemes, desktop themes, cursor themes, icon themes, wallpapers, fonts, or panel to see current values and installed options.
2. Call `kde_look_set` with the fields to update: `global_theme`, `reset_layout`, `color_scheme`, `accent_color`, `desktop_theme`, `cursor_theme`, `cursor_size`, `icon_theme`, `widget_style`, `wallpaper`, `wallpaper_fill_mode`, `fonts`, or `panel`.
3. Only pass `reset_layout=true` with `global_theme` when the person explicitly wants their panel and widget layout reset to the theme default.
4. For stock upstream KDE Breeze on LevitateOS (whose global theme defaults point at the OS scheme and wallpaper), call `kde_look_set` with `color_scheme` set to BreezeDark or BreezeLight, `desktop_theme` set to default or breeze-dark, `icon_theme` set to breeze-dark or breeze, `cursor_theme`, and `wallpaper` set to `/usr/share/wallpapers/Next`.
5. To create and apply a custom color scheme (or switch to a built-in OS palette) in one call, use `kde_color_scheme_save` with `preset` set to acornos-dark, acornos-light, emberos-dark, emberos-light, levitateos-dark, or levitateos-light, or with `id`, optional `name`, and `palette` containing `#RRGGBB` values (at least surface, text, and accent when no `preset` is given). Pass `apply=false` to save without activating.
6. To import a wallpaper from disk or save an inline SVG wallpaper into `~/.local/share/wallpapers/` and apply it in one call, use `kde_wallpaper_save` with `source_path` (copied by default, or moved when `move_source=true`) or `svg` plus `id`, and optional `fill_mode` and `apply`.
7. To build or incrementally update a custom icon pack under `~/.local/share/icons/` with Breeze and hicolor fallbacks, use `kde_icon_theme_save` with `id`, optional `name`, `comment`, `inherits`, `apply`, and `icons` (each entry specifies a category, icon name, and either inline safe SVG markup or a local PNG/SVG file path). Saving clears Plasma's icon cache and notifies running apps when applied.

## User-scoped System Settings

1. Call `kde_setting_get` without `file` to list allowed KDE config files and common setting keys.
2. Call `kde_setting_get(file="kwinrc", groups=["NightColor"], key="Active")` to inspect the current value before changing it.
3. Call `kde_setting_set` with `file`, `groups`, `key`, and `value` (plus optional `type` and `reload`), or `delete=true` to reset a key to its default. Restricted credential and action-restriction keys are refused.

## Displays and power

- Call `kde_display_get` to inspect outputs, modes, scaling, and rotation, then `kde_display_set` to update `output` with `enable`, `mode`, `scale`, or `rotation`.
- Call `kde_power_get` to check supported power profiles, then `kde_power_set` with `profile` set to power-saver, balanced, or performance.
