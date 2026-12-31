# Security policy

Please do **not** open a public issue for a security problem. Report it through GitHub's private vulnerability reporting on this repository, with the version, the system and the steps. An image that shows the problem helps most; do not send one with your own data.

## What matters most

1. Anything that makes the program **write to a searched disk**, or save files onto it without the explicit switch.
2. Anything that lets **another site, user or computer** use the web interface.
3. A crafted disk or image that writes **outside of the chosen folder**, runs code, or runs a script in the web interface.

Crashes, endless loops and unlimited memory use on a damaged image are bugs too; for them an ordinary issue is fine.

## Known and intended

- The web interface has the rights of the program. While it runs as administrator, whoever uses this account can read the disks through it.
- `--i-know-this-overwrites-deleted-files` does what its name says.
- A saved search (`.xfdr`) and the reports hold names of files. Treat them as private.

Only the latest version gets fixes.
