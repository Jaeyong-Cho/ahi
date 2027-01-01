# The Server owns Agent Model Defaults

Applying a choice in the model picker also saves the model settings for future
Sessions, as `/model` of Claude Code does: a user who had to save them apart chose
model and effort again in every Session. Other open Sessions keep theirs. The Server
owns those defaults because it starts every Session and can serve several windows.
The configured Agent name scopes the defaults across Spaces on the same Machine.

The Server takes the confirmed settings from the Conversation once the Agent has gone
through an apply, and writes their ordered ACP setting IDs and values to
`agent-model-defaults.json` through the Store. Save and clear replace the file
atomically. The status line reports the result after the write, for a few seconds, as
applying closes the picker. Future Sessions keep the previous defaults if the write fails.
When the file is absent, the Server starts with an empty map.

The Server captures the defaults when it opens a new Session, including a Child
Session. A Session that a Clear opens takes instead the model settings of the one it
replaces. The Connection applies them after ACP `session/new` and before the first
queued operation. It applies the model first and checks each value, as a manual
selection is checked, against the latest ACP choices, including those of a
`config_option_update`. One setting can reset another or offer what it lacked, so
it repeats until nothing changes, at most once more than there are settings. If the
Agent then does not hold a value, the Session shows the failed setting and continues
with the choices the Agent confirmed.

The Session Record keeps what the Session's Agent is to hold: the captured defaults
until the Agent confirms its settings, and then those. A retried `session/new` so
still gets the defaults. On reopen, the Connection brings the session back to them
after ACP `session/load` in the same way, as an Agent can forget a change that no
prompt used. A record without them keeps what the Agent loads.

Agent Model Defaults belong to the Store. Agent configuration files continue to
describe how to start the Agent.

The window opens the picker for the prompts `/model` and `/effort`, and applies a value
written after them, instead of sending them to the Agent, which could only answer with
text. An Agent that offers no such setting over ACP still gets the prompt. While an
apply waits for the Agent, which may then offer the setting, the command waits too.

The picker sends only the values the user picked, also one equal to what the Session holds.
The values it shows can be older than an apply that waits for the turn to end, and sending
them all would undo that one. The Server still saves all that the Agent confirms.

An Agent offers the efforts of a model only once the session uses that model. The picker
so applies the model and the other settings together, and when the new model lacks a
value, the Session takes and saves what the Agent confirmed, and says so. Asking for the
model first would cost a second step, and during a turn a wait until it ends.
