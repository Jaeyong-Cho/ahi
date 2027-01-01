# The Server owns Agent Model Defaults

The model picker can save the current model settings for future Sessions. The Server
owns those defaults because it starts every Session and can serve several windows.
The configured Agent name scopes the defaults across Spaces on the same Machine.

The Server takes the confirmed settings from the Conversation and writes their
ordered ACP setting IDs and value IDs to `agent-model-defaults.json` through the
Store. Save and clear replace the file atomically. The picker reports the result
after the write, and future Sessions keep the previous defaults if the write fails.
When the file is absent, the Server starts with an empty map.

The Server captures the defaults when it opens a new Session, including a Child
Session. The Connection applies them after ACP `session/new` and before the first
queued operation. It applies the model first and checks each subsequent value
against the latest ACP choices. If a setting has disappeared or the Agent rejects
a value, the Session shows the failed setting and continues with the choices the
Agent confirmed.

On reopen, the Session uses the settings its Agent returns through ACP
`session/load`. Agent Model Defaults belong to the Store. Agent configuration
files continue to describe how to start the Agent.
