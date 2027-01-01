# A Space is not its directory

A Space was a directory: the Store, the protocol and the window all found it by its path, and adding one meant picking a folder. As in herdr, the user wants a new Space to open a shell in the home directory at once, and to `cd` to where the work is. So a Space has an identity of its own, and its directory is only where its first tab now is, which also names it.

## Considered Options

- **The home directory in place of the folder picker, with a Space still its directory**: a small change, but there could be only one new Space at a time, and it would stay the one of the home directory after a `cd`.
- **The tab in front names the Space**: the names in the sidebar would change as the user goes from tab to tab.
- **A new Space in the directory of the tab in front**, the default of herdr: a new Space is for other work, so it starts at home. A new tab does start in the directory of the tab last in front in its Space.
- **Merging Spaces that come to the same directory**: a `cd` would move tabs between Spaces.

## Consequences

- Several Spaces can be in the same directory, and have the same name.
- Running `ahi` in a directory shows the oldest Space that is now there, and adds one only when there is none.
- The first tab can be a Session, which has the Space be where its Agent works. When the first tab closes, the next one takes its part.
- What the Store kept of Spaces by their directories has to be read still.
- On another Machine, a new Space opens the home directory there, so no path needs to be typed.
- Windows has no Terminals to `cd` in yet, and keeps the folder picker until it does.
