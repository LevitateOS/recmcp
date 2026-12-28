---
name: login-page
description: Personalize the reclogin screen with Agent Pages (Standard 0.1) via preview, approval, publish, and rollback.
---

Use these tools to design a custom `reclogin` login screen for `me` or `system`.
Every page is validated strictly and rendered without a browser, JavaScript, or network access.

## Steps

1. Call `login_page_guide` to read the complete rule set, allowed HTML and CSS, granular protected slots, CSS custom properties, limits, and local images.
2. Call `login_page_get` if you are editing an existing page, inspecting version history (`what="versions"`), or checking available local images (`what="images"`).
3. Call `login_page_preview` with `html` and `css` (or atomic `edits`, or an earlier `version_id`) and optional `disclosure` (`human-only`, `ai-assisted`, or `ai-autonomous`). Fix every reported error and preview again until it succeeds.
4. Show the rendered PNG preview to the person and wait for explicit approval before publishing.
5. Call `login_page_publish` with the exact `preview_id` returned by `login_page_preview`. The tool asks the person first, re-validates the preview, and saves the previous live page for rollback.
6. To restore the built-in login screen, call `login_page_remove` with `confirm=true`. The removed page is kept in version history. Pressing F1 on the login screen also toggles back to the built-in screen at any time.
