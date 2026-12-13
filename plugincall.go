package main

import (
	"context"
	"encoding/json"
	"errors"
	"slices"
	"sync"
	"time"
)

// Calls from relay-core to a native plugin (design/plugins-native.md §7,
// step 3). When the native app runs the Dev.to plugin, Buffer, AI and
// Insights still need its posts and articles: relay-core emits
// "plugin:call", the app passes it to the plugin that serves the method,
// and answers with Reply. The Wails app has no plugins and never gets here.

// pluginCallTimeout bounds a call; a stuck plugin fails the caller.
const pluginCallTimeout = 30 * time.Second

type pluginReply struct {
	result json.RawMessage
	err    string
}

type pluginCalls struct {
	mu      sync.Mutex
	next    uint64
	pending map[uint64]chan pluginReply
	served  []string
}

// pluginCaller calls a plugin's method and decodes its reply into out.
type pluginCaller func(ctx context.Context, out any, method string, args ...any) error

// call asks the app to run method on the plugin that serves it.
func (s *PluginHostService) call(ctx context.Context, out any, method string, args ...any) error {
	ch := make(chan pluginReply, 1)
	s.calls.mu.Lock()
	if s.calls.pending == nil {
		s.calls.pending = map[uint64]chan pluginReply{}
	}
	s.calls.next++
	id := s.calls.next
	s.calls.pending[id] = ch
	s.calls.mu.Unlock()
	defer func() {
		s.calls.mu.Lock()
		delete(s.calls.pending, id)
		s.calls.mu.Unlock()
	}()
	if args == nil {
		args = []any{}
	}
	s.emit("plugin:call", map[string]any{"id": id, "method": method, "args": args})
	ctx, cancel := context.WithTimeout(ctx, pluginCallTimeout)
	defer cancel()
	select {
	case r := <-ch:
		if r.err != "" {
			return errors.New(r.err)
		}
		if out == nil {
			return nil
		}
		return json.Unmarshal(r.result, out)
	case <-ctx.Done():
		return errors.New(method + ": the plugin didn't answer")
	}
}

// Reply is the app's answer to a "plugin:call".
func (s *PluginHostService) Reply(id uint64, result json.RawMessage, errText string) error {
	s.calls.mu.Lock()
	ch, ok := s.calls.pending[id]
	s.calls.mu.Unlock()
	if !ok {
		return errors.New("no such call (it may have timed out)")
	}
	ch <- pluginReply{result: result, err: errText}
	return nil
}

// SetServed is told which services running native plugins serve. Go's own
// PostService then asks the plugin instead of keeping a second copy of
// Dev.to's state.
func (s *PluginHostService) SetServed(services []string) {
	s.calls.mu.Lock()
	s.calls.served = slices.Clone(services)
	s.calls.mu.Unlock()
	bufferByPlugin.Store(slices.Contains(services, "BufferService"))
	if s.posts == nil {
		return
	}
	if slices.Contains(services, "PostService") {
		s.posts.setPlugin(s.call)
	} else {
		s.posts.setPlugin(nil)
	}
}
