//go:build windows

package sockdir

import (
	"regexp"
	"strings"
	"testing"

	"golang.org/x/sys/windows"
)

// aces returns the trustees of a path's DACL entries, read back from
// Windows, and the DACL's SDDL for error messages. SDDL writes some SIDs as
// aliases (SY for SYSTEM, LA for the built-in Administrator, which is the
// account CI runs as), so each is converted back to a SID.
func aces(t *testing.T, path string) (sids []*windows.SID, dacl string) {
	t.Helper()
	sd, err := windows.GetNamedSecurityInfo(path, windows.SE_FILE_OBJECT, windows.DACL_SECURITY_INFORMATION)
	if err != nil {
		t.Fatalf("GetNamedSecurityInfo(%s): %v", path, err)
	}
	s := sd.String()
	i := strings.Index(s, "D:")
	if i < 0 {
		t.Fatalf("%s has no DACL (anyone may open it): %s", path, s)
	}
	dacl = s[i:]
	// An ACE is "(type;flags;rights;object;inherit object;trustee)".
	for _, m := range regexp.MustCompile(`\(([^)]*)\)`).FindAllStringSubmatch(dacl, -1) {
		f := strings.Split(m[1], ";")
		if len(f) < 6 {
			t.Fatalf("unexpected ACE %q in %s", m[1], dacl)
		}
		if f[0] != "A" {
			t.Fatalf("unexpected ACE type %q in %s", f[0], dacl)
		}
		sid, err := windows.StringToSid(f[5])
		if err != nil {
			t.Fatalf("trustee %q in %s: %v", f[5], dacl, err)
		}
		sids = append(sids, sid)
	}
	return sids, dacl
}

// TestSocketDACL is PS-1 on Windows (design/plugins.md §8.4): the socket file
// AF_UNIX creates must be open only to the current user and SYSTEM, with no
// entries inherited from the temp directory (Administrators, Users, …).
func TestSocketDACL(t *testing.T) {
	dir, sock := listen(t)
	u, err := windows.GetCurrentProcessToken().GetTokenUser()
	if err != nil {
		t.Fatal(err)
	}
	me := u.User.Sid

	for _, p := range []string{dir, sock} {
		sids, dacl := aces(t, p)
		t.Logf("%s: %s", p, dacl)
		// The directory must not inherit; the socket inherits from it.
		if p == dir && !strings.HasPrefix(dacl, "D:P") {
			t.Errorf("%s: DACL isn't protected, so it can inherit from its parent: %s", p, dacl)
		}
		hasMe := false
		for _, s := range sids {
			if !s.Equals(me) && !s.IsWellKnown(windows.WinLocalSystemSid) {
				t.Errorf("%s grants %s, want only the user and SYSTEM: %s", p, s, dacl)
			}
			hasMe = hasMe || s.Equals(me)
		}
		if !hasMe {
			t.Errorf("%s doesn't grant the user (%s): %s", p, me, dacl)
		}
	}
}
