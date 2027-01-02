# A Server owns the Sessions

Closing the window ended every Agent, so a long task could not be left to run. `ahi server` is now the one owner of the ACP connections, the Conversations and the store. A window is a client of it: it gets a snapshot on attaching, then every change, one JSON object a line over a Unix socket in the directory of ahi that only the user can open. The window starts the Server when none answers, and it runs until `ahi server stop` or logout. This replaces the consequence of ADR 0001 that closing the window ends the Agents.

A window on another machine speaks the same protocol: `ahi --connect <host>` runs `ssh <host> ahi connect`, which joins its standard input and output to the socket there. So `ssh` does the authentication and the encryption, and no Server listens on the network. Such a window takes the Agents from the Server, has a new Space open in the home directory of the Server (see [ADR 0007](0007-a-space-is-not-its-directory.md)), and reads no file of its own computer as one of the Server.

## Considered Options

- **herdr-core**, which already keeps agents running without a window: it runs them in terminals and draws their TUIs, so there is no conversation for ahi to draw.
- **The window keeping its own Registry on Windows, and a remote one elsewhere**: two ways to do each task. Windows has Unix sockets too, by the crate `uds_windows`, so the same Server and window run there.
- **Named pipes on Windows**: a naming and a security descriptor of their own, and a synchronous handle of one blocks a write while a read is pending.

## Consequences

- On Windows the socket has the ACL of `%APPDATA%\ahi`, which admits the user, SYSTEM and Administrators, where elsewhere its mode does. As Windows ends no process group, each Agent runs in a job of its own, by `ahi-cli job`, which ends what it started with it, and ends itself with the Server. The Server is in none: a shell of a Terminal and the console programs in it end with its pseudo console, and a program with a window of its own, such as an editor, stays.
- A window reads `config.toml` for what it shows, and the Server reads it again whenever it starts an Agent. An Agent gets the environment of the window that started the Server, not of the one that is open.
- A Server outlives the window that started it, so after an update an old one can answer a new window. The hello tells the version of each, so the window then offers to restart the Server. No command of the CLI says hello: `server stop` stops one of any version, and through `connect` it is the window at the other end that judges. The hellos and `stop` keep their shape across versions for that, and the Server says in its hello how many Sessions a restart would stop. A window on another machine ends no Server: it names both versions for the user to run `ahi server stop` there, and its update restarts the app alone.
- The Server reads every record when it starts, and they grew by about 37 MB a day, so when it starts and then daily it removes those of a Session and all below it once all were closed and last saved more than 7 days ago. The conversation that the Agent keeps stays, and `/resume` can read it back.
