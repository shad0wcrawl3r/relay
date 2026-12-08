//go:build windows

package sockdir

import (
	"unsafe"

	"golang.org/x/sys/windows"
)

// sddl is the directory's security descriptor: a protected DACL (P, so
// nothing is inherited from the parent) with full access for the user and
// SYSTEM, inherited by files and subdirectories (OICI).
func sddl() (string, error) {
	u, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		return "", err
	}
	sid := u.User.Sid.String()
	return "D:P(A;OICI;FA;;;" + sid + ")(A;OICI;FA;;;SY)", nil
}

// makeDir creates the directory with its DACL already in place, so there's
// no moment where it carries the parent's inherited entries.
func makeDir(dir string) error {
	s, err := sddl()
	if err != nil {
		return err
	}
	sd, err := windows.SecurityDescriptorFromString(s)
	if err != nil {
		return err
	}
	p, err := windows.UTF16PtrFromString(dir)
	if err != nil {
		return err
	}
	sa := windows.SecurityAttributes{SecurityDescriptor: sd}
	sa.Length = uint32(unsafe.Sizeof(sa))
	return windows.CreateDirectory(p, &sa)
}
