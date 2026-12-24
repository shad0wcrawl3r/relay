package main

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"unicode"

	"github.com/shad0wcrawl3r/relay/internal/config"
	"github.com/shad0wcrawl3r/relay/internal/plane"
	"github.com/shad0wcrawl3r/relay/internal/unlock"
)

// The core side of the gate's Locked. methods (design/plugins-native.md §4):
// the lock state, unlocking through the OS (internal/unlock), and the Plane
// data of a locked project or module while it's unlocked. The Rust app lets
// only plugins with the locked_data permission reach these. Lock keys, names
// and data are never logged here.

var errNotLockable = errors.New("not a locked project or module")

// PluginLockState is what's lockable and what's unlocked right now.
type PluginLockState struct {
	// Lockable is the [privacy] LOCKED list.
	Lockable []string `json:"lockable"`
	// Unlocked maps each unlocked key to when its unlock expires (Unix ms).
	Unlocked map[string]int64 `json:"unlocked"`
	// AutoLockMinutes is how long an unlock lasts.
	AutoLockMinutes int `json:"autoLockMinutes"`
	// Method is how unlocking verifies the user (Touch ID, password…).
	Method unlock.Method `json:"method"`
}

func (s *PluginHostService) lockedPlane() (*PlaneService, error) {
	if s.plane == nil {
		return nil, errors.New("Plane isn't available")
	}
	return s.plane, nil
}

// LockedState reports the lock state.
func (s *PluginHostService) LockedState() (PluginLockState, error) {
	p, err := s.lockedPlane()
	if err != nil {
		return PluginLockState{}, err
	}
	// An error reads as "everything locked" in a plugin.
	if err := config.Unreadable(); err != nil {
		return PluginLockState{}, err
	}
	c := config.GetConfig()
	st := PluginLockState{Lockable: append([]string{}, c.Privacy.Locked...), Unlocked: map[string]int64{}, AutoLockMinutes: c.Privacy.AutoLockMinutes, Method: unlock.Available()}
	if st.AutoLockMinutes <= 0 {
		st.AutoLockMinutes = 15
	}
	for k, t := range p.locks.Unlocked() {
		st.Unlocked[k] = t.UnixMilli()
	}
	return st, nil
}

// lockLabel is the plugin's name for what it unlocks, made safe for the OS
// prompt: one short line, and always said to be a locked project or module,
// so a plugin can't word the prompt as something else.
func lockLabel(key, name string) string {
	name = strings.Map(func(r rune) rune {
		if unicode.IsControl(r) {
			return ' '
		}
		return r
	}, strings.TrimSpace(name))
	if r := []rune(name); len(r) > 60 {
		name = string(r[:60]) + "…"
	}
	kind := "project"
	if strings.HasPrefix(key, "module:") {
		kind = "module"
	}
	if name == "" {
		return "a locked Plane " + kind
	}
	return "the locked " + kind + " " + name
}

// LockedUnlock unlocks key after the OS confirms the device owner. name is
// the plugin's name for it; relay-core's own name wins while it has Plane data.
func (s *PluginHostService) LockedUnlock(key, name string) error {
	p, err := s.lockedPlane()
	if err != nil {
		return err
	}
	if !plane.Lockable(key) {
		return errNotLockable
	}
	label := p.lockName(key)
	if label == "locked Plane items" {
		label = lockLabel(key, name)
	}
	return p.unlockAs(key, label)
}

// LockedLock relocks key, or everything when key is empty.
func (s *PluginHostService) LockedLock(key string) error {
	p, err := s.lockedPlane()
	if err != nil {
		return err
	}
	p.Lock(key)
	return nil
}

// LockedSetLockable adds key to the locked list or takes it off; taking off
// one that's locked needs the OS confirmation, as in Settings.
func (s *PluginHostService) LockedSetLockable(key string, locked bool) error {
	p, err := s.lockedPlane()
	if err != nil {
		return err
	}
	return p.SetLockable(key, locked)
}

// PluginLockedData is a locked project (with its items, minus those in
// modules still locked) or a locked module and its items.
type PluginLockedData struct {
	Project *plane.Project `json:"project,omitempty"`
	Module  *plane.Module  `json:"module,omitempty"`
	// ProjectID is the module's project.
	ProjectID string       `json:"projectId,omitempty"`
	Items     []plane.Item `json:"items"`
}

// lockedSource is the Plane data to answer from: relay-core's own sync, or,
// when the Plane plugin serves Plane (the native app), the plugin's board.
// The plugin has already left out what's locked; Redact applies the locks
// again here either way.
func (s *PluginHostService) lockedSource(p *PlaneService) (plane.Snapshot, error) {
	if !planeByPlugin.Load() {
		return p.client.Last(), nil
	}
	var snap plane.Snapshot
	if err := s.call(context.Background(), &snap, "PlaneService.Snapshot"); err != nil {
		return plane.Snapshot{}, fmt.Errorf("couldn't read the Plane plugin's board: %w", err)
	}
	return snap, nil
}

// LockedData returns a locked project's or module's Plane data, only while
// it (and, for a module, its project) is unlocked.
func (s *PluginHostService) LockedData(key string) (PluginLockedData, error) {
	p, err := s.lockedPlane()
	if err != nil {
		return PluginLockedData{}, err
	}
	if !plane.Lockable(key) {
		return PluginLockedData{}, errNotLockable
	}
	if p.locks.Locked(key) {
		return PluginLockedData{}, plane.ErrLocked
	}
	// Redact applies every lock, so an unlocked project still leaves out
	// items of its modules that are locked.
	last, err := s.lockedSource(p)
	if err != nil {
		return PluginLockedData{}, err
	}
	snap := p.locks.Redact(last)
	for _, pr := range snap.Projects {
		if key == plane.ProjectKey(pr.Identifier) {
			if pr.Locked {
				return PluginLockedData{}, plane.ErrLocked
			}
			pr := pr
			return PluginLockedData{Project: &pr, Items: pr.Items}, nil
		}
		for _, m := range pr.Modules {
			if key != plane.ModuleKey(m.ID) {
				continue
			}
			if pr.Locked || m.Locked {
				return PluginLockedData{}, plane.ErrLocked
			}
			m := m
			items := []plane.Item{}
			for _, it := range pr.Items {
				for _, id := range it.ModuleIDs {
					if id == m.ID {
						items = append(items, it)
						break
					}
				}
			}
			return PluginLockedData{Module: &m, ProjectID: pr.ID, Items: items}, nil
		}
	}
	return PluginLockedData{}, errors.New("that isn't in the last Plane sync")
}
