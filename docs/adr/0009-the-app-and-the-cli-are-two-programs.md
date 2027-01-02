# The App and the CLI are two programs

One executable, `ahi`, was the window, the Server, the MCP server and the commands of an Agent, and it took any argument that it did not know as a request for a window. So `ahi --help` opened one, and where an Agent ran it in a sandbox, macOS aborted it while it registered as an app. There are now two executables: `ahi-app` only shows the window, and `ahi-cli` is everything else and links no GPUI. Neither opens a window for an argument that it does not know, and `ahi-cli` opens none at all.

## Considered Options

- **One executable that refuses unknown arguments**: it stops the crash with a change of one file, and herdr is one executable too. But the program that Agents run would still hold the window, one mistake away from opening it.
- **`ahi` for the commands and `ahi-app` for the window**: the instructions of Agents, other Machines and habits would go on unchanged. The user chose two names that each say which program it is.
- **`ahi` kept as a short name of `ahi-cli`**: a third name for two programs.

## Consequences

- Nothing is called `ahi` any more but the app that the system lists. The install scripts remove the old executable, as it would open a window of the old version.
- The two are installed side by side, and `ahi-app` starts the Server from the `ahi-cli` beside it. They are always of one version.
- On Windows the Server still runs in the process of the window (ADR 0003). `ahi-cli` is there for what an Agent runs.
- A window finds no `ahi-cli` on a Machine that has 0.5.0 or older, and says to install it. Such a Machine had to be updated anyway, as the versions must match.
- The update button of 0.5.0 restarts `ahi`, which is gone on Linux and Windows. The user opens the App by hand that one time. On macOS it restarts `ahi.app`, which stays.
