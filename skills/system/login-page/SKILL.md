---
name: login-page
description: Personalize the reclogin screen with Agent Pages (Standard 0.1) via preview, approval, publish, and rollback.
---

Use these tools to design a custom `reclogin` login screen for `me` or `system`.
Every page is validated strictly and rendered without a browser, JavaScript, or network access.
A page can hold text in every script, images, tables, folds (`details`), links within the page, and animations. A link to a website is drawn and opens nothing, so give the address as text.

## Steps

1. Call `login_page_guide` to read the complete rule set, allowed HTML and CSS, granular protected slots, dynamic state selectors, CSS custom properties, limits, and local images.
2. Call `login_page_get` to inspect the current live page (or the shipped default page, returned with `source: "default"` and `live: false`, when no override is published), version history (`what="versions"`), or available local images (`what="images"`).
3. Call `login_page_preview` with `html` and `css` (or atomic `edits` against the live or shipped default page, or an earlier `version_id`), optional `disclosure` (`human-only`, `ai-assisted`, or `ai-autonomous`), and optional `state` (`login`, `wrong-password`, `return`, `guest`, `guest-running`, `other`, `no-users`, `expired-password`, `shutdown`, `keyboard`, `session-menu`, `caps-lock`, `second-screen`, `auto`, `checking`, `starting`, `cancelling`, `returning`, `ending-guest`, `restarting`, or `shutting-down`). Fix every reported error and preview again until it succeeds.
4. Show the rendered PNG preview (and check key states such as `wrong-password`, `expired-password`, `shutdown`, `keyboard`, and `second-screen` when styling broadly) to the person and wait for explicit approval before publishing.
5. Call `login_page_publish` with the exact `preview_id` returned by `login_page_preview`. The tool asks the person first, re-validates the preview, and saves the previous live page for rollback.
6. To restore the shipped default login screen, call `login_page_remove` with `confirm=true`. The removed page is kept in version history. Pressing F1 on the login screen toggles between the Agent Page and the compiled built-in recovery screen at any time.
