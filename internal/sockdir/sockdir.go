// Package sockdir makes the per-launch directory that plugin sockets live in
// (design/plugins.md §2). Only the current user may open it.
//
// On macOS and Linux that's mode 0700. Windows ignores Unix mode bits: an
// AF_UNIX socket file takes its access list from its directory, so there the
// directory is created with a protected DACL (nothing inherited from its
// parent) granting only the current user and SYSTEM.
package sockdir

// Make creates dir, which must not exist yet, so that only the current user
// can open what's put in it. Its parent must exist.
func Make(dir string) error { return makeDir(dir) }
