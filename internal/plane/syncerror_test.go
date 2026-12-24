package plane

import (
	"context"
	"net/http"
	"testing"

	"github.com/shad0wcrawl3r/relay/internal/config"
)

func TestFailedSyncHidesPrivateNamesAndReplies(t *testing.T) {
	t.Cleanup(func() { config.Override(func(c *config.Config) { c.Privacy.Locked = nil }) })
	for _, tc := range []struct {
		locked []string
		want   string
	}{{[]string{"project:PUB"}, "plane: 500"}, {nil, "PUB: plane: 500"}} {
		config.Override(func(c *config.Config) { c.Privacy.Locked = tc.locked })
		fail, status, body := "/work-items/", http.StatusInternalServerError, `{"detail":"Salary bands exploded"}`
		c := modulePlane(t, &fail, &status, &body)
		snap, err := c.Sync(context.Background(), true)
		if err == nil || err.Error() != tc.want || snap.Error != tc.want {
			t.Errorf("err=%v snap=%q want %q", err, snap.Error, tc.want)
		}
	}
}
