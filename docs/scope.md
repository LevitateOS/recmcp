# What belongs in recmcp

Decided by the owner, 2026-12-22. It replaces the earlier line, "recmcp is for
the rec* programs only".

recmcp is the place an agent goes to on this computer: an information desk. It
tells the agent what only this computer can tell it, and does what is done here
in a way of its own. It is not a wrapper around the system's ordinary commands.

## The test

**Would a capable agent with a shell and `sudo` already know how to do this?**

- **Yes: it stays out.** Every agent knows how to configure sshd, edit a file in
  `/etc` or make an account. A tool for it adds nothing, and a tool for each
  thing root can do has no end.
- **No, this computer has to tell it: it belongs here.**

What belongs here:

- what this computer is, what state it is in and what needs attention;
- how things are done here: software through Recipe, two roots with recab,
  updates with recupdate, the boot loader with recboot;
- what just happened: a failed service, a root that fell back, a new release;
- how to reach the person (below).

An agent's power to act as root is not recmcp's to give. That is the mark of
LevitateOS's `docs/ai-accounts.md`; recmcp gives the knowledge.

## Today's tools held against the test

- `restart` stays: it knows about the two roots and about who is signed in.
- `service` mostly wraps an ordinary command. It can go once `sudo` works inside
  the mark, and not before: until then it is the only way an agent has. What it
  adds today, the settings save point before the first lasting change, then needs
  another place.
- `firewall_state`, `firewall_change` and `firewall_check` stay: the firewall
  here is recfirewall, a way of this computer's own, which it has to tell.

## A message to the person

`tell_person`, set up with `sudo recmcp messages ntfy` (README). An agent knows how to send mail, but not which person, on which
channel and with which account. recmcp does: the agent says "tell my
person this", and it is delivered the way the person set up.

- It informs; it does not ask for approval of ordinary work.
- Off until the person sets up a channel.
- Short: what happened and on which computer. No logs and no secrets, because a
  message usually passes through somebody else's server.
- The channel's own password or key is not in anything recmcp tells the agent. An
  agent with a shell can read it from the file all the same.
- The message that an agent session started is not the agent's to send. The
  launcher (`tools/recagent`) is to send it over the same channel, so that a
  misled agent cannot leave it out. Not built.

The channels, in the order they are built (the owner, 2026-12-22): ntfy, a push
message to the phone (built); then mail; then WhatsApp.

Open: whether the person can answer. An answer that allows a step kept for a
person, such as erasing a disk, has to prove who sent it.
