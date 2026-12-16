# Memospot

Memospot is a desktop app that runs Memos locally and presents it in its own window.

## Language

**Managed Memos server**:
The local Memos server that Memospot runs as its own child process, in contrast to a remote server it connects to. Memospot owns starting it, recovering a leftover instance after an unclean exit, and stopping it cleanly when the app exits.
_Avoid_: managed process, memos_process, sidecar child

**User path**:
A filesystem location configured by the user for Memos or Memospot: the Memos data directory, the Memos binary path, the Memos working directory, or the backups directory.
_Avoid_: custom path, configured path string
