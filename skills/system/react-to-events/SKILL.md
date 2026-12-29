---
name: react-to-events
description: Have the agent react by itself when something happens on this computer, such as a failed service, a root that fell back, a new release or a nearly full disk. Use when the person wants to be told, or wants the agent to look into it, without asking each time.
---

# React to an event

<!-- rules -->
Two ways, in this order. Rules of recagent work with no agent program open and nobody signed in. The events this server pushes reach only a program that is running and subscribed.

## Rules: an agent that starts by itself

recagent keeps the rules, watches for the events and starts the agents. This server only passes a rule on. Its tool is `rules`:

```
rules(what="add", name="nginx-down", event="service_failed", service="nginx", agent="claude", may="look", instructions="nginx failed on this computer. Read its log, find the cause and tell me with tell_person. Change nothing.")
```

- `rules(what="show")` lists them, with `name` it shows one. `rules(what="try", name="nginx-down")` starts one now. `rules(what="remove", name="nginx-down")` takes one away, `rules(what="off")` stops all and `rules(what="on")` turns them on again.
- The agent that starts knows nothing of your conversation. Say in `instructions` what happened, what to read first and what it may do.
- `may` is `look` or `fix`. Ask the person which they want. A `fix` agent is root, and whoever can make the service fail can put text before it: name one `service` or `mount`.
- `agent` is `claude`, `codex` or `opencode`, or give `command` instead. `opencode` cannot be used with `look`.
- Each start costs the person's own provider plan. The limits are `longest_minutes`, `pause_minutes` and `per_day`; left out, they are 20, 10 and 3.
- `add`, `try` and `on` need root, which works without a password in an AI started with `recagent run`. Elsewhere the answer is a command: give it to the person, such as `sudo recagent rules on`.
- recagent sends "started" and "ended" to the person's phone where they set that up with `sudo recmcp messages ntfy`.

<!-- /rules -->
## Events in a running agent program

This server pushes six events to a program that subscribes (four on OpenRC, which has no verified journal). Nothing subscribes by itself, and recmcp starts no agent: the person sets it up in their agent program. An event gives no rights. Without a grant the agent can only look.

## The events

- `service_failed`: a service ended in failure and is not started again. It takes an optional `service`, such as `sshd`, to watch only that one. The payload has `service`, `result` and `failed_at`. `logs(service="sshd.service", time="-1h")` says why. Under OpenRC (AcornOS) it comes at once for a service that did not start, when the computer (or a runlevel) started or later by hand (a start cancelled with Ctrl-C counts too), and within about a minute for one whose program is gone. `failed_at` is when it was seen.
- `root_fell_back`: a new root did not start well and recab went back to the other. Only with two roots. The payload has `root`, `back_to`, `how` and `found_at`. `system(part="roots")` says what runs now. It comes from a file of recab's, and with systemd also from the journal for an older recab. AcornOS keeps no list of its starts, so there it counts as news for a day, and a second restart on that day can tell it again.
- `release_available`: the daily check found a newer release. The payload has `version`, `serial` and `installed_serial`. `system(part="release")` says what it brings.
- `disk_nearly_full`: a file system passed 90% full. The payload has `mount`, `percent`, `size_bytes` and `free_bytes`. `system(part="disks")` lists them.
- `log_flood`: systemd only. One verified sender wrote over 1,000 log lines in a minute, three minutes in a row. The payload has `sender`, `lines_per_minute` and `found_at`.
- `log_new_error`: systemd only. A message kind with importance 0 to 3 that was not seen in the log before appeared (told once per start of the computer). The payload has `sender`, `importance`, `id` and `found_at`. Call `logs(view="lines", kind="ID")` to read it.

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
- `event` is one of the six names above (four on OpenRC). `args` is only for `service_failed`.
- The prompt should hold enough to act on without this conversation: what happened, what to read first, and whether the agent may change anything. OpenCode asks the person to authorize the watch when it is created.
- `/automation` also lists, pauses, resumes and deletes automations.

## Facts

- Each event is sent once, not repeated while the problem lasts. A service that keeps failing is told once, and again only after it ran for a minute or ended well. A nearly full disk is told once, and again only after it was below 88% and passed 90% again.
- The person is often not there when an event wakes an agent. `tell_person(message="sshd failed and is running again. The cause was a full disk.")` sends the outcome to their phone, once they set it up with `sudo recmcp messages ntfy`. It brings no answer back.
- An agent that was away gets what it missed when it comes back, where the system log gives a position to continue from. Under OpenRC `service_failed` has no such position: after a broken connection the failures that hold now are told.
- Other agent programs that speak the events extension of MCP can subscribe the same way: `events/list` names what is offered.
