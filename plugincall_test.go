package main

import (
	"encoding/json"
	"strings"
	"testing"
	"time"

	"github.com/shad0wcrawl3r/relay/internal/posts"
)

// fakeApp answers "plugin:call" events as the native app would, from canned
// plugin replies, and records what was asked.
type fakeApp struct {
	host    *PluginHostService
	replies map[string]string // method → JSON result; missing → error
	asked   chan string
}

func (f *fakeApp) emit(name string, data any) {
	if name != "plugin:call" {
		return
	}
	m := data.(map[string]any)
	method := m["method"].(string)
	b, _ := json.Marshal(m["args"])
	f.asked <- method + " " + string(b)
	go func() {
		if r, ok := f.replies[method]; ok {
			_ = f.host.Reply(m["id"].(uint64), json.RawMessage(r), "")
		} else {
			_ = f.host.Reply(m["id"].(uint64), nil, "relay-devto doesn't serve "+method)
		}
	}()
}

func TestGoAsksTheDevtoPlugin(t *testing.T) {
	ps := testService(t)
	// A local file the plugin owns now: Go must not answer from it.
	local, _ := ps.store.Save(posts.Post{Meta: posts.Meta{Title: "Local copy", DevtoID: 7}})

	h := &PluginHostService{posts: ps}
	app := &fakeApp{host: h, asked: make(chan string, 10), replies: map[string]string{
		"PostService.PublishedURL":    `"https://dev.to/me/live-7"`,
		"PostService.RecordPromotion": `{"id":"x","title":"From the plugin","promotions":[{"bufferId":"b9"}]}`,
		"PostService.Article":         `{"id":7,"published":true,"page_views_count":12,"url":"https://dev.to/me/live-7"}`,
	}}
	h.emit = app.emit

	// Without the plugin serving, Go answers itself.
	if _, err := ps.PublishedURL(local.ID); err == nil || len(app.asked) != 0 {
		t.Fatal("Go asked a plugin that isn't serving")
	}

	h.SetServed([]string{"PostService", "ShipLogService"})
	url, err := ps.PublishedURL(local.ID)
	if err != nil || url != "https://dev.to/me/live-7" {
		t.Fatalf("PublishedURL = %q, %v", url, err)
	}
	if got := <-app.asked; got != `PostService.PublishedURL ["`+local.ID+`"]` {
		t.Fatalf("asked %s", got)
	}
	p, err := ps.RecordPromotion(local.ID, posts.Promotion{BufferID: "b9", At: time.Unix(0, 0)})
	if err != nil || p.Title != "From the plugin" || p.Promotions[0].BufferID != "b9" {
		t.Fatalf("RecordPromotion = %+v, %v", p, err)
	}
	if got := <-app.asked; !strings.Contains(got, `"bufferId":"b9"`) {
		t.Fatalf("promotion sent as %s", got)
	}
	if a, ok := ps.remoteArticle(7); !ok || a.PageViewsCount != 12 {
		t.Fatalf("remoteArticle = %+v, %v", a, ok)
	}
	<-app.asked

	// A plugin error comes back as the caller's error.
	if _, err := ps.Get(local.ID); err == nil || !strings.Contains(err.Error(), "doesn't serve PostService.Get") {
		t.Fatalf("Get error = %v", err)
	}
	<-app.asked

	// Plugin stopped: Go answers itself again.
	h.SetServed(nil)
	if p, err := ps.Get(local.ID); err != nil || p.Title != "Local copy" {
		t.Fatalf("after the plugin stopped: %+v, %v", p, err)
	}
	if err := h.Reply(999, nil, ""); err == nil {
		t.Fatal("a reply to no call was accepted")
	}
}
