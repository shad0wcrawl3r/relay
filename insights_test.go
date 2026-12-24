package main

import (
	"context"
	"errors"
	"testing"
	"time"

	"github.com/zalando/go-keyring"

	"github.com/shad0wcrawl3r/relay/internal/buffer"
)

func TestInsightsCacheMissesANewPromotion(t *testing.T) {
	keyring.MockInit()
	// Signed out, so asking Buffer fails without leaving the machine.
	s := &BufferService{client: buffer.New()}
	s.insights.byID = map[string]map[string]buffer.PostMetrics{"p": {"a": {Found: true}}}
	s.insights.at = map[string]time.Time{"p": time.Now()}

	m, err := s.metrics(context.Background(), "p", []string{"a"}, false)
	if err != nil || !m["a"].Found {
		t.Fatalf("cached: %v, %v", m, err)
	}
	if _, err := s.metrics(context.Background(), "p", []string{"a", "new"}, false); !errors.Is(err, buffer.ErrNotConnected) {
		t.Fatalf("err = %v, want Buffer to be asked about the new promotion", err)
	}
}
