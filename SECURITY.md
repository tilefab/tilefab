# Security policy

## Supported versions

tilefab is in `0.x`. Fixes go into a new version of the latest minor release of each crate
(`tilefab`, `tilefab-core`, `tilefab-term`, `tilefab-widget`, `tilefab-input`,
`tilefab-session`, `tilefab-demo`, `tilefab-quickstart`); older minor releases get no backports.

| Version | Supported |
| --- | --- |
| 0.1.x (latest) | yes |

## Reporting a vulnerability

Please do not open a public issue or pull request for a vulnerability.

Report it privately through GitHub: on the repository's **Security** tab, choose **Report a
vulnerability** (<https://github.com/tilefab/tilefab/security/advisories/new>). Include:

- the crate and version (or commit) affected;
- what an attacker controls (text printed through tilefab, pasted input, a history file…) and
  what they gain;
- the steps or a minimal program to reproduce it, and the terminal emulator used if it matters.

tilefab is maintained on a volunteer basis: reports are handled as soon as possible, in this
order: acknowledgment, assessment, fix and new versions on crates.io, then a GitHub security
advisory, also submitted to the [RustSec advisory database](https://rustsec.org/). Reporters
are credited in the advisory unless they prefer otherwise. Please keep the details private
until the advisory is published.

## Scope

tilefab draws to a terminal and reads the keyboard; it often shows text that comes from
elsewhere (logs, command output, user input). In scope, for example:

- text passed to tilefab that reaches the terminal as an escape sequence or a control
  character: tilefab is meant to filter them on every path to the screen (cells,
  `Text::from_ansi`, the line editor, pastes, the history, a session's writers keep SGR
  styles only), bidi controls included; and text that `Text::from_ansi` lets through but
  hides from view while it is still copied with a selection (it ignores SGR `8`,
  *concealed*, for that reason);
- the history file of the line editor: read or written through a path an attacker controls,
  or left readable by other users. On Unix it is meant to be private (mode `0o600`, directory
  `0o700`); a symbolic link given as its path is resolved once, when the history is loaded,
  and after that the file is opened without following links, refused unless it is a regular
  file, and rewritten through a new temporary file. On Windows, tilefab sets no access rights
  and opens the file without that protection against links: the file and its directory get
  the rights of the directory they are created in. Under `%LOCALAPPDATA%` (where
  `tilefab-demo` puts it) they are private to the user by default; an application that puts
  the history elsewhere chooses those rights;
- a crash, a hang or unbounded memory use caused by input an application cannot reasonably
  check (text, key and paste sequences, terminal replies);
- a terminal left in raw mode or in the alternate screen after an error or a panic.

Out of scope: vulnerabilities of terminal emulators themselves, of the operating system, or
of a dependency alone (report those upstream; do tell us if tilefab makes one worse or needs
a new version), and attacks that need an already compromised user account.

## How the project limits the risk

- No `unsafe` code: `unsafe_code = "forbid"` for every crate of the workspace.
- `cargo deny` checks dependencies (RustSec advisories, yanked versions, licenses, sources)
  on every pull request and once a week.
- Fuzz targets (`fuzz/`) cover the parsing and drawing of untrusted text: `Buffer::set_string`,
  `Text::from_ansi`, the line editor, the line widget and the layout.
- CI actions and tools are pinned (actions by commit SHA, tools by version).
