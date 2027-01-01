# The Server owns Agent Model Defaults

The model picker can save the current model settings for future Sessions. The Server
owns those defaults because it starts every Session and can serve several windows.
The configured Agent name scopes the defaults across Spaces on the same Machine.

The Server takes the confirmed settings from the Conversation, after the selections
still waiting for the Agent, and writes their ordered ACP setting IDs and values to `agent-model-defaults.json` through the
Store. Save and clear replace the file atomically. The picker reports the result
after the write, and future Sessions keep the previous defaults if the write fails.
When the file is absent, the Server starts with an empty map.

The Server captures the defaults when it opens a new Session, including a Child
Session. The Connection applies them after ACP `session/new` and before the first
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
