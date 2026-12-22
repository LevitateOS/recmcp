---
name: react-to-events
description: Have the agent react by itself when something happens on this computer, such as a failed service, a root that fell back, a new release or a nearly full disk. Use when the person wants to be told, or wants the agent to look into it, without asking each time.
---

# React to an event

This server pushes four events to a program that subscribes. Nothing subscribes by itself, and recmcp starts no agent: the person sets it up in their agent program. An event gives no rights. Without a grant the agent can only look.

## The events

- `service_failed`: a service ended in failure and is not started again by systemd. It takes an optional `service`, such as `sshd`, to watch only that one. The payload has `service`, `result` and `failed_at`. `logs(service="sshd.service", time="-1h")` says why.
- `root_fell_back`: a new root did not start well and recab went back to the other. Only with two roots. The payload has `root`, `back_to`, `how` and `found_at`. `system(part="roots")` says what runs now.
- `release_available`: the daily check found a newer release. The payload has `version`, `serial` and `installed_serial`. `system(part="release")` says what it brings.
- `disk_nearly_full`: a file system passed 90% full. The payload has `mount`, `percent`, `size_bytes` and `free_bytes`. `system(part="disks")` lists them.

The payload holds names, versions, times and numbers only, never text from a log. The agent that is woken gets the text with `logs`.

## In OpenCode (2.5.1 and later)

An automation runs only in a local session, and only while OpenCode runs. In such a session the person types `/automation` and says what they want, or the agent creates one:

```
tools.automation.create({
  name: "sshd failed",
  trigger: { type: "event", server: "levitate", event: "service_failed", args: { service: "sshd" } },
  action: { type: "prompt", prompt: "sshd failed on this computer. Read system, then logs for sshd.service, and tell me what is wrong. Change nothing." }
})
```

- `server` is the name this server has in OpenCode: `levitate` on LevitateOS, `ember` on EmberOS, `acorn` on AcornOS. `recmcp connect` sets it.
- `event` is one of the four names above. `args` is only for `service_failed`.
- The prompt should hold enough to act on without this conversation: what happened, what to read first, and whether the agent may change anything. OpenCode asks the person to authorize the watch when it is created.
- `/automation` also lists, pauses, resumes and deletes automations.

## Facts

- Each event is sent once, not repeated while the problem lasts. A service that keeps failing is told once, and again only after it ran for a minute or ended well. A nearly full disk is told once, and again only after it was below 88% and passed 90% again.
- The person is often not there when an event wakes an agent. `tell_person(message="sshd failed and is running again. The cause was a full disk.")` sends the outcome to their phone, once they set it up with `sudo recmcp messages ntfy`. It brings no answer back.
- An agent that was away gets what it missed when it comes back, where the system log gives a position to continue from.
- Other agent programs that speak the events extension of MCP can subscribe the same way: `events/list` names what is offered.
