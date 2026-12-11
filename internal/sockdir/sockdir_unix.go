//go:build !windows

package sockdir

import "os"

func makeDir(dir string) error {
	if err := os.Mkdir(dir, 0o700); err != nil {
		return err
	}
	// Mkdir's mode is masked by the umask; 0700 only ever loses bits, but
	// set it outright so the result doesn't depend on the environment.
	return os.Chmod(dir, 0o700)
}
