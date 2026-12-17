# Security Policy

## Supported versions

Only the latest release receives fixes.

## Reporting a vulnerability

Please **do not** open a public issue for security problems.

Report privately through GitHub: go to the repository's **Security** tab and choose
**Report a vulnerability**. Include the version, steps to reproduce, and the impact you see.

You can expect an acknowledgement within a week. Once a fix is released you will be credited
in the release notes unless you prefer otherwise.

## Scope notes

- The app reads raw NTFS metadata when run as Administrator. Bugs that let a crafted volume
  crash the app or read outside the MFT are in scope.
- Delete actions always ask for confirmation. Anything that deletes without confirmation,
  or deletes something other than the selected item, is in scope.
