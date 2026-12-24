package plane

import (
	"testing"

	"github.com/shad0wcrawl3r/relay/internal/config"
)

func TestUnreadableSettingsLockEverything(t *testing.T) {
	config.Override(func(c *config.Config) { c.Privacy.Locked = nil })
	config.SetUnreadable(true)
	t.Cleanup(func() { config.SetUnreadable(false) })
	l := NewLocks()
	l.Unlock("project:ENG")
	snap := Snapshot{Projects: []Project{{ID: "p", Identifier: "ENG", Items: []Item{{ID: "i"}}}}}
	if r := l.Redact(snap); !r.Projects[0].Locked || len(r.Projects[0].Items) != 0 || l.Allowed(snap, "p", "i") {
		t.Errorf("shown with the lock list unknown: %+v", r.Projects[0])
	}
}
