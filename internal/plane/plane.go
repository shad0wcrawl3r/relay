// Package plane reads and writes a Plane workspace over OAuth.
//
// Plane is the source of truth: everything here is held in memory for the
// life of the process and never written to disk or logs (Teaching in
// particular). Only the OAuth token is persisted, in the OS keychain.
package plane

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/shad0wcrawl3r/relay/internal/config"
	"github.com/shad0wcrawl3r/relay/internal/logs"
	"golang.org/x/sync/errgroup"
)

// States whose items get their comment thread fetched during sync, so the
// Attention view can say who spoke last.
var threadStates = map[string]bool{"needs review": true, "in debate": true}

type Snapshot struct {
	Connected bool      `json:"connected"`
	Workspace string    `json:"workspace"`
	AppURL    string    `json:"appUrl"`
	Me        Member    `json:"me"`
	Projects  []Project `json:"projects"`
	SyncedAt  time.Time `json:"syncedAt"`
	Error     string    `json:"error"`
	// Cached is set while showing the on-disk display cache, before the first
	// live sync of this run. The UI must not write to Plane from it.
	Cached bool `json:"cached"`
	// Syncing marks a snapshot sent ahead of a sync that's still running,
	// such as the one right after connecting.
	Syncing bool `json:"syncing"`
	// CaptureProject is the project ID quick capture starts in; set by Arrange.
	CaptureProject string `json:"captureProject"`
	// BufferPlan is set when the Buffer planning board is on; BufferPlanError
	// holds its last load error.
	BufferPlan      bool   `json:"bufferPlan"`
	BufferPlanError string `json:"bufferPlanError"`
}

type Member struct {
	ID    string `json:"id"`
	Name  string `json:"name"`
	IsBot bool   `json:"isBot"`
}

type Project struct {
	ID         string `json:"id"`
	Name       string `json:"name"`
	Identifier string `json:"identifier"`
	// Private: the project is lockable; Locked: it is locked right now, so
	// Items is empty. Both are set by Redact.
	Private bool `json:"private"`
	Locked  bool `json:"locked"`
	// Color is a palette name from Settings, or empty for automatic; set by Arrange.
	Color string `json:"color"`
	// Source is "buffer" for the Buffer planning board; empty for Plane.
	Source string `json:"source"`
	// HiddenItems counts items held back because their module is locked.
	HiddenItems int      `json:"hiddenItems"`
	States      []State  `json:"states"`
	Labels      []Label  `json:"labels"`
	Modules     []Module `json:"modules"`
	Cycles      []Cycle  `json:"cycles"`
	Items       []Item   `json:"items"`
}

type State struct {
	ID      string `json:"id"`
	Name    string `json:"name"`
	Color   string `json:"color"`
	Group   string `json:"group"`
	Default bool   `json:"default"`
}

type Label struct {
	ID    string `json:"id"`
	Name  string `json:"name"`
	Color string `json:"color"`
}

type Module struct {
	ID      string `json:"id"`
	Name    string `json:"name"`
	Status  string `json:"status"`
	Private bool   `json:"private"`
	Locked  bool   `json:"locked"`
}

type Cycle struct {
	ID        string `json:"id"`
	Name      string `json:"name"`
	StartDate string `json:"startDate"`
	EndDate   string `json:"endDate"`
}

type Item struct {
	ID         string   `json:"id"`
	ProjectID  string   `json:"projectId"`
	Key        string   `json:"key"`
	Name       string   `json:"name"`
	StateID    string   `json:"stateId"`
	Priority   string   `json:"priority"`
	LabelIDs   []string `json:"labelIds"`
	ModuleIDs  []string `json:"moduleIds"`
	CycleIDs   []string `json:"cycleIds"`
	TargetDate string   `json:"targetDate"`
	CreatedAt  string   `json:"createdAt"`
	UpdatedAt  string   `json:"updatedAt"`
	// CompletedAt is when Plane last moved the item to a completed state.
	CompletedAt string `json:"completedAt"`
	CreatedBy   string `json:"createdBy"`
	// Agent is true when the item carries the agent label or the agent has
	// commented on it.
	Agent bool `json:"agent"`
	// Thread fields are filled only for threadStates; CommentCount is -1
	// when unknown.
	CommentCount       int    `json:"commentCount"`
	LastCommentAt      string `json:"lastCommentAt"`
	LastCommentByAgent bool   `json:"lastCommentByAgent"`
}

type ItemDetail struct {
	Item
	DescriptionHTML string     `json:"descriptionHtml"`
	Comments        []Comment  `json:"comments"`
	Activity        []Activity `json:"activity"`
}

type Comment struct {
	ID        string `json:"id"`
	HTML      string `json:"html"`
	CreatedAt string `json:"createdAt"`
	Author    Member `json:"author"`
	Agent     bool   `json:"agent"`
}

type Activity struct {
	ID        string `json:"id"`
	Actor     Member `json:"actor"`
	Verb      string `json:"verb"`
	Field     string `json:"field"`
	OldValue  string `json:"oldValue"`
	NewValue  string `json:"newValue"`
	CreatedAt string `json:"createdAt"`
}

// ItemPatch is a partial update; nil fields are left alone.
type ItemPatch struct {
	Name       *string   `json:"name,omitempty"`
	StateID    *string   `json:"stateId,omitempty"`
	Priority   *string   `json:"priority,omitempty"`
	LabelIDs   *[]string `json:"labelIds,omitempty"`
	TargetDate *string   `json:"targetDate,omitempty"`
}

type NewItem struct {
	ProjectID       string `json:"projectId"`
	Name            string `json:"name"`
	StateID         string `json:"stateId"`
	Priority        string `json:"priority"`
	DescriptionHTML string `json:"descriptionHtml"`
}

type meta struct {
	states  []State
	labels  []Label
	modules []Module
	cycles  []Cycle
	// moduleOf and cycleOf (item ID -> module/cycle IDs) cost one call per
	// module and cycle, so the board pass leaves them to Enrich. membersAt is
	// zero until Enrich has fetched them once.
	moduleOf   map[string][]string
	cycleOf    map[string][]string
	membersAt  time.Time
	fetchedAt  time.Time
	labelNames map[string]string
}

type thread struct {
	updatedAt string
	count     int
	lastAt    string
	lastAgent bool
	anyAgent  bool
	fetchedAt time.Time
}

type Client struct {
	auth *auth
	api  *client

	mu      sync.Mutex
	members map[string]Member
	meta    map[string]*meta
	threads map[string]thread
	// raw is the board pass's work items per project, rebuilt by Enrich.
	raw  map[string]rawBoard
	me   Member
	last Snapshot
	// epoch counts disconnects; a sync that started before one is stale.
	epoch uint64
}

func New() *Client {
	a := &auth{}
	return &Client{
		auth:    a,
		api:     &client{auth: a, bucket: newBucket(bucketLimit, bucketReserve, bucketWindow)},
		meta:    map[string]*meta{},
		threads: map[string]thread{},
		raw:     map[string]rawBoard{},
		members: map[string]Member{},
	}
}

func (c *Client) Connected() bool {
	_, err := c.auth.load()
	return err == nil
}

func (c *Client) Workspace() string {
	if t, err := c.auth.load(); err == nil {
		return t.Workspace
	}
	return ""
}

func (c *Client) Connect(ctx context.Context, openURL func(string)) error {
	_, err := c.auth.authorize(ctx, openURL)
	if err == nil {
		c.mu.Lock()
		c.meta = map[string]*meta{}
		c.threads = map[string]thread{}
		c.raw = map[string]rawBoard{}
		c.mu.Unlock()
	}
	return err
}

func (c *Client) Disconnect() error {
	c.mu.Lock()
	c.epoch++
	c.meta = map[string]*meta{}
	c.threads = map[string]thread{}
	c.raw = map[string]rawBoard{}
	c.members = map[string]Member{}
	c.last = Snapshot{}
	c.mu.Unlock()
	_ = clearCache()
	return c.auth.clear()
}

// AppURL is the Plane web UI base, used for "Open in Plane".
func AppURL() string {
	cfg := config.GetConfig()
	if cfg.Plane.AppURL != "" {
		return strings.TrimRight(cfg.Plane.AppURL, "/")
	}
	u, err := url.Parse(cfg.Plane.BaseURL)
	if err != nil || u.Host == "" {
		return "https://app.plane.so"
	}
	if u.Host == "api.plane.so" {
		return "https://app.plane.so"
	}
	return u.Scheme + "://" + u.Host
}

// Last returns the most recent snapshot without hitting the network.
func (c *Client) Last() Snapshot {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.last
}

// Sync is the board pass: projects, their states, labels, modules, cycles and
// work items, about five calls a project, so it fits in the rate limiter's
// burst and the board goes live (and writable) quickly. Module and cycle
// membership and comment counts come from the last Enrich, or are carried
// over from the previous snapshot (the display cache at launch) until Enrich
// runs. Metadata is refreshed when older than metaTTL or when force is set.
func (c *Client) Sync(ctx context.Context, force bool) (Snapshot, error) {
	ctx = Background(ctx) // opening an item or a write goes first
	c.mu.Lock()
	epoch := c.epoch
	prev := itemsByID(c.last)
	c.mu.Unlock()
	snap := Snapshot{Connected: c.Connected(), Workspace: c.Workspace(), AppURL: AppURL()}
	if !snap.Connected {
		return snap, nil
	}
	if err := c.loadMembers(ctx, force); err != nil {
		return c.fail(snap, err)
	}
	projects, err := list[rawProject](ctx, c.api, "/projects/", nil)
	if err != nil {
		return c.fail(snap, err)
	}

	out := make([]Project, 0, len(projects))
	var outMu sync.Mutex
	g, gctx := errgroup.WithContext(ctx)
	g.SetLimit(3)
	for _, rp := range projects {
		if rp.ArchivedAt != "" {
			continue
		}
		g.Go(func() error {
			p, err := c.syncProject(gctx, rp, force, prev)
			if err != nil {
				return fmt.Errorf("%s: %w", rp.Identifier, err)
			}
			outMu.Lock()
			out = append(out, p)
			outMu.Unlock()
			return nil
		})
	}
	if err := g.Wait(); err != nil {
		return c.fail(snap, err)
	}
	// Arrange puts them in the user's order when the snapshot is shown.
	sort.Slice(out, func(i, j int) bool { return out[i].Name < out[j].Name })

	c.mu.Lock()
	snap.Me = c.me
	c.mu.Unlock()
	snap.Projects = out
	snap.SyncedAt = time.Now()
	if !c.publish(snap, epoch) {
		// Disconnected mid-sync: don't bring the old workspace back.
		return Snapshot{AppURL: AppURL(), Projects: []Project{}}, nil
	}
	return snap, nil
}

// Enrich is the detail pass after Sync: module and cycle membership (one
// call per module and current cycle) and the comment threads of items in
// threadStates, each refreshed when stale or when force is set. It rebuilds
// the last snapshot from the board pass's items, so it never shows items
// Sync didn't. An error leaves the board as it was.
func (c *Client) Enrich(ctx context.Context, force bool) (Snapshot, error) {
	ctx = Background(ctx) // opening an item or a write goes first
	c.mu.Lock()
	epoch := c.epoch
	snap := c.last
	prev := itemsByID(snap)
	raw := make(map[string]rawBoard, len(c.raw))
	for k, v := range c.raw {
		raw[k] = v
	}
	c.mu.Unlock()
	if snap.Cached || !snap.Connected || snap.Error != "" || snap.SyncedAt.IsZero() {
		return snap, nil
	}

	projects := make([]Project, len(snap.Projects))
	g, gctx := errgroup.WithContext(ctx)
	g.SetLimit(3)
	for i, p := range snap.Projects {
		rb, ok := raw[p.ID]
		if !ok {
			projects[i] = p
			continue
		}
		g.Go(func() error {
			m, err := c.memberships(gctx, p.ID, force)
			if err != nil {
				return fmt.Errorf("%s: %w", p.Identifier, err)
			}
			states := stateNames(m)
			for _, ri := range rb.items {
				if ri.ArchivedAt == "" && threadStates[states[string(ri.State)]] {
					// A failed thread keeps its last known summary.
					_, _ = c.thread(gctx, p.ID, ri, force)
				}
			}
			projects[i] = c.build(rb.rp, m, rb.items, prev)
			return nil
		})
	}
	if err := g.Wait(); err != nil {
		return c.Last(), err
	}
	snap.Projects = projects
	c.mu.Lock()
	same := c.last.SyncedAt.Equal(snap.SyncedAt)
	c.mu.Unlock()
	if !same || !c.publish(snap, epoch) {
		// A newer sync or a disconnect won; its snapshot stands.
		return c.Last(), nil
	}
	return snap, nil
}

// publish makes snap the last snapshot and writes the display cache, unless
// the client was disconnected since epoch.
func (c *Client) publish(snap Snapshot, epoch uint64) bool {
	c.mu.Lock()
	if c.epoch != epoch {
		c.mu.Unlock()
		return false
	}
	c.last = snap
	c.mu.Unlock()
	if err := saveCache(snap); err != nil {
		logs.For("plane").Error("could not write the display cache", "error", err)
	}
	return true
}

func itemsByID(snap Snapshot) map[string]Item {
	out := map[string]Item{}
	for _, p := range snap.Projects {
		for _, it := range p.Items {
			out[it.ID] = it
		}
	}
	return out
}

func (c *Client) fail(snap Snapshot, err error) (Snapshot, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if errors.Is(err, ErrNotConnected) {
		snap.Connected = false
	}
	// Keep showing the last good data alongside the error.
	if c.last.Connected && snap.Connected {
		snap = c.last
	}
	snap.Error = err.Error()
	return snap, err
}

// orEmpty keeps JSON arrays as [] rather than null for the frontend.
func orEmpty[T any](s []T) []T {
	if s == nil {
		return []T{}
	}
	return s
}

const metaTTL = 10 * time.Minute

func (c *Client) loadMembers(ctx context.Context, force bool) error {
	c.mu.Lock()
	have := len(c.members) > 0 && c.me.ID != ""
	c.mu.Unlock()
	if have && !force {
		return nil
	}
	var me rawMember
	if err := c.api.do(ctx, http.MethodGet, "/api/v1/users/me/", nil, &me); err != nil {
		// Not fatal; "me" only drives "your turn" heuristics.
		me = rawMember{}
	}
	members, err := list[rawMember](ctx, c.api, "/members/", nil)
	if err != nil {
		var apiErr *APIError
		if !errors.As(err, &apiErr) {
			return err
		}
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	for _, m := range members {
		c.members[m.ID] = Member{ID: m.ID, Name: m.name(), IsBot: m.IsBot}
	}
	if me.ID != "" {
		c.me = Member{ID: me.ID, Name: me.name()}
	}
	return nil
}

func (c *Client) member(id string, detail *rawMember) Member {
	if detail != nil && detail.ID != "" {
		return Member{ID: detail.ID, Name: detail.name(), IsBot: detail.IsBot}
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	if m, ok := c.members[id]; ok {
		return m
	}
	return Member{ID: id, Name: "Someone"}
}

func isAgent(m Member) bool {
	name := config.GetConfig().Agent.Name
	return m.IsBot || (name != "" && strings.EqualFold(m.Name, name))
}

// projectMeta returns a project's states, labels, modules and cycles,
// fetched together when older than metaTTL or when force is set. Membership
// is kept from the previous meta; memberships refreshes it.
func (c *Client) projectMeta(ctx context.Context, pid string, force bool) (*meta, error) {
	c.mu.Lock()
	old := c.meta[pid]
	c.mu.Unlock()
	if old != nil && !force && time.Since(old.fetchedAt) < metaTTL {
		return old, nil
	}
	base := "/projects/" + pid
	var (
		states  []rawState
		labels  []rawLabel
		modules []rawModule
		cycles  []rawCycle
	)
	g, gctx := errgroup.WithContext(ctx)
	g.Go(func() (err error) { states, err = list[rawState](gctx, c.api, base+"/states/", nil); return })
	g.Go(func() (err error) { labels, err = list[rawLabel](gctx, c.api, base+"/labels/", nil); return })
	// Modules and cycles can be disabled per project; treat errors as empty.
	g.Go(func() error { modules, _ = list[rawModule](gctx, c.api, base+"/modules/", nil); return nil })
	g.Go(func() error { cycles, _ = list[rawCycle](gctx, c.api, base+"/cycles/", nil); return nil })
	if err := g.Wait(); err != nil {
		return nil, err
	}

	sort.SliceStable(states, func(i, j int) bool { return states[i].Sequence < states[j].Sequence })
	next := &meta{
		moduleOf:   map[string][]string{},
		cycleOf:    map[string][]string{},
		labelNames: map[string]string{},
		fetchedAt:  time.Now(),
	}
	if old != nil {
		// Never written after creation, so sharing them is safe.
		next.moduleOf, next.cycleOf, next.membersAt = old.moduleOf, old.cycleOf, old.membersAt
	}
	for _, s := range states {
		next.states = append(next.states, State{ID: s.ID, Name: s.Name, Color: s.Color, Group: s.Group, Default: s.Default})
	}
	for _, l := range labels {
		next.labels = append(next.labels, Label{ID: l.ID, Name: l.Name, Color: l.Color})
		next.labelNames[l.ID] = l.Name
	}
	for _, md := range modules {
		next.modules = append(next.modules, Module{ID: md.ID, Name: md.Name, Status: md.Status})
	}
	today := time.Now().Format("2006-01-02")
	for _, cy := range cycles {
		// Only current and upcoming cycles are useful as a filter.
		if cy.EndDate != "" && cy.EndDate[:min(10, len(cy.EndDate))] < today {
			continue
		}
		next.cycles = append(next.cycles, Cycle{ID: cy.ID, Name: cy.Name, StartDate: cy.StartDate, EndDate: cy.EndDate})
	}
	c.mu.Lock()
	c.meta[pid] = next
	c.mu.Unlock()
	return next, nil
}

// memberships refreshes which items are in which module and current cycle
// when older than metaTTL or when force is set.
func (c *Client) memberships(ctx context.Context, pid string, force bool) (*meta, error) {
	m, err := c.projectMeta(ctx, pid, false)
	if err != nil {
		return nil, err
	}
	if !force && !m.membersAt.IsZero() && time.Since(m.membersAt) < metaTTL {
		return m, nil
	}
	base := "/projects/" + pid
	moduleOf, cycleOf := map[string][]string{}, map[string][]string{}
	add := func(to map[string][]string, path, id string) {
		rows, err := list[rawMembership](ctx, c.api, path, nil)
		if err != nil {
			return
		}
		for _, r := range rows {
			item := string(r.Issue)
			if item == "" {
				item = r.ID
			}
			to[item] = append(to[item], id)
		}
	}
	for _, md := range m.modules {
		add(moduleOf, base+"/modules/"+md.ID+"/module-issues/", md.ID)
	}
	for _, cy := range m.cycles {
		add(cycleOf, base+"/cycles/"+cy.ID+"/cycle-issues/", cy.ID)
	}
	if ctx.Err() != nil {
		return nil, ctx.Err()
	}
	next := *m
	next.moduleOf, next.cycleOf, next.membersAt = moduleOf, cycleOf, time.Now()
	c.mu.Lock()
	if c.meta[pid] == m {
		c.meta[pid] = &next
	}
	c.mu.Unlock()
	return &next, nil
}

// rawBoard is one project's work items from the last board pass.
type rawBoard struct {
	rp    rawProject
	items []rawItem
}

// itemFields is what the board needs from the work-item list. Leaving out
// description_html keeps the pages small; Detail fetches it per item.
var itemFields = url.Values{"fields": {strings.Join([]string{
	"id", "name", "sequence_id", "state", "priority", "labels", "target_date",
	"created_at", "updated_at", "completed_at", "created_by", "archived_at",
	"module", "module_ids", "cycle", "cycle_id",
}, ",")}}

func (c *Client) syncProject(ctx context.Context, rp rawProject, force bool, prev map[string]Item) (Project, error) {
	m, err := c.projectMeta(ctx, rp.ID, force)
	if err != nil {
		return Project{}, err
	}
	params := url.Values{}
	for k, v := range itemFields {
		params[k] = v
	}
	raw, err := list[rawItem](ctx, c.api, "/projects/"+rp.ID+"/work-items/", params)
	if err != nil {
		return Project{}, err
	}
	c.mu.Lock()
	c.raw[rp.ID] = rawBoard{rp: rp, items: raw}
	c.mu.Unlock()
	return c.build(rp, m, raw, prev), nil
}

func stateNames(m *meta) map[string]string {
	out := map[string]string{}
	for _, s := range m.states {
		out[s.ID] = strings.ToLower(s.Name)
	}
	return out
}

// build turns a project's raw items into the board. Until memberships has
// run once, module and cycle IDs come from prev (the last snapshot); comment
// summaries come from the thread cache, else from prev.
func (c *Client) build(rp rawProject, m *meta, raw []rawItem, prev map[string]Item) Project {
	stateName := stateNames(m)
	agentLabel := strings.ToLower(config.GetConfig().Agent.Label)

	p := Project{
		ID: rp.ID, Name: rp.Name, Identifier: rp.Identifier,
		States: orEmpty(m.states), Labels: orEmpty(m.labels), Modules: orEmpty(m.modules), Cycles: orEmpty(m.cycles),
		Items: make([]Item, 0, len(raw)),
	}
	for _, ri := range raw {
		if ri.ArchivedAt != "" {
			continue
		}
		it := c.toItem(rp, m, ri)
		old, hadOld := prev[ri.ID]
		if m.membersAt.IsZero() && hadOld {
			it.ModuleIDs = append([]string{}, old.ModuleIDs...)
			it.CycleIDs = append([]string{}, old.CycleIDs...)
		}
		for _, l := range it.LabelIDs {
			if agentLabel != "" && strings.ToLower(m.labelNames[l]) == agentLabel {
				it.Agent = true
			}
		}
		if threadStates[stateName[it.StateID]] {
			c.mu.Lock()
			th, ok := c.threads[ri.ID]
			c.mu.Unlock()
			switch {
			case ok:
				it.CommentCount, it.LastCommentAt, it.LastCommentByAgent = th.count, th.lastAt, th.lastAgent
				it.Agent = it.Agent || th.anyAgent
			case hadOld:
				it.CommentCount, it.LastCommentAt, it.LastCommentByAgent = old.CommentCount, old.LastCommentAt, old.LastCommentByAgent
				it.Agent = it.Agent || old.Agent
			}
		}
		p.Items = append(p.Items, it)
	}
	return p
}

func (c *Client) toItem(rp rawProject, m *meta, ri rawItem) Item {
	it := Item{
		ID: ri.ID, ProjectID: rp.ID,
		Key:  fmt.Sprintf("%s-%d", rp.Identifier, ri.SequenceID),
		Name: ri.Name, StateID: string(ri.State), Priority: ri.Priority,
		TargetDate: ri.TargetDate, CreatedAt: ri.CreatedAt, UpdatedAt: ri.UpdatedAt, CompletedAt: ri.CompletedAt,
		CommentCount: -1, LabelIDs: []string{},
		ModuleIDs: append([]string{}, m.moduleOf[ri.ID]...), CycleIDs: append([]string{}, m.cycleOf[ri.ID]...),
	}
	if it.Priority == "" {
		it.Priority = "none"
	}
	for _, l := range ri.Labels {
		it.LabelIDs = append(it.LabelIDs, string(l))
	}
	if len(it.ModuleIDs) == 0 {
		for _, md := range ri.ModuleIDs {
			it.ModuleIDs = append(it.ModuleIDs, string(md))
		}
		if ri.Module != "" {
			it.ModuleIDs = append(it.ModuleIDs, string(ri.Module))
		}
	}
	if len(it.CycleIDs) == 0 && ri.Cycle != "" {
		it.CycleIDs = []string{string(ri.Cycle)}
	}
	if len(it.CycleIDs) == 0 && ri.CycleID != "" {
		it.CycleIDs = []string{string(ri.CycleID)}
	}
	it.CreatedBy = c.member(string(ri.CreatedBy), ri.CreatedByDetail).Name
	return it
}

// thread summarises an item's comments, cached until the item changes.
func (c *Client) thread(ctx context.Context, pid string, ri rawItem, force bool) (thread, error) {
	c.mu.Lock()
	th, ok := c.threads[ri.ID]
	c.mu.Unlock()
	if ok && !force && th.updatedAt == ri.UpdatedAt && time.Since(th.fetchedAt) < 5*time.Minute {
		return th, nil
	}
	comments, err := c.comments(ctx, pid, ri.ID)
	if err != nil {
		return thread{}, err
	}
	th = thread{updatedAt: ri.UpdatedAt, count: len(comments), fetchedAt: time.Now()}
	for _, cm := range comments {
		th.anyAgent = th.anyAgent || cm.Agent
	}
	if n := len(comments); n > 0 {
		th.lastAt, th.lastAgent = comments[n-1].CreatedAt, comments[n-1].Agent
	}
	c.mu.Lock()
	c.threads[ri.ID] = th
	c.mu.Unlock()
	return th, nil
}

func (c *Client) comments(ctx context.Context, pid, id string) ([]Comment, error) {
	raw, err := list[rawComment](ctx, c.api, "/projects/"+pid+"/work-items/"+id+"/comments/", nil)
	if err != nil {
		return nil, err
	}
	out := make([]Comment, 0, len(raw))
	for _, rc := range raw {
		author := rc.ActorDetail
		authorID := string(rc.Actor)
		if authorID == "" {
			authorID = string(rc.CreatedBy)
		}
		m := c.member(authorID, author)
		out = append(out, Comment{ID: rc.ID, HTML: rc.CommentHTML, CreatedAt: rc.CreatedAt, Author: m, Agent: isAgent(m)})
	}
	sort.SliceStable(out, func(i, j int) bool { return out[i].CreatedAt < out[j].CreatedAt })
	return out, nil
}

// Detail fetches one item with description, comments and activity.
func (c *Client) Detail(ctx context.Context, pid, id string) (ItemDetail, error) {
	var ri rawItem
	if err := c.api.do(ctx, http.MethodGet, "/projects/"+pid+"/work-items/"+id+"/", nil, &ri); err != nil {
		return ItemDetail{}, err
	}
	rp, m, err := c.projectFor(ctx, pid)
	if err != nil {
		return ItemDetail{}, err
	}
	d := ItemDetail{Item: c.toItem(rp, m, ri), DescriptionHTML: ri.DescriptionHTML, Activity: []Activity{}}
	if d.Comments, err = c.comments(ctx, pid, id); err != nil {
		return ItemDetail{}, err
	}
	for _, cm := range d.Comments {
		d.Agent = d.Agent || cm.Agent
	}
	acts, err := list[rawActivity](ctx, c.api, "/projects/"+pid+"/work-items/"+id+"/activities/", nil)
	if err == nil {
		for _, a := range acts {
			if a.Field == "comment" || a.Verb == "" {
				continue
			}
			d.Activity = append(d.Activity, Activity{
				ID: a.ID, Actor: c.member(string(a.Actor), a.ActorDetail), Verb: a.Verb, Field: a.Field,
				OldValue: a.OldValue, NewValue: a.NewValue, CreatedAt: a.CreatedAt,
			})
		}
		sort.SliceStable(d.Activity, func(i, j int) bool { return d.Activity[i].CreatedAt > d.Activity[j].CreatedAt })
	}
	return d, nil
}

func (c *Client) projectFor(ctx context.Context, pid string) (rawProject, *meta, error) {
	m, err := c.projectMeta(ctx, pid, false)
	if err != nil {
		return rawProject{}, nil, err
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	for _, p := range c.last.Projects {
		if p.ID == pid {
			return rawProject{ID: p.ID, Name: p.Name, Identifier: p.Identifier}, m, nil
		}
	}
	return rawProject{ID: pid}, m, nil
}

// ErrStale refuses writes while the UI shows the display cache: it may be
// out of date, so a change made from it could undo someone else's.
var ErrStale = errors.New("Plane is still syncing; try again once it finishes")

func (c *Client) stale() bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.last.Cached
}

func (c *Client) Update(ctx context.Context, pid, id string, p ItemPatch) error {
	if c.stale() {
		return ErrStale
	}
	body := map[string]any{}
	if p.Name != nil {
		body["name"] = *p.Name
	}
	if p.StateID != nil {
		body["state"] = *p.StateID
	}
	if p.Priority != nil {
		body["priority"] = *p.Priority
	}
	if p.LabelIDs != nil {
		body["labels"] = *p.LabelIDs
	}
	if p.TargetDate != nil {
		if *p.TargetDate == "" {
			body["target_date"] = nil
		} else {
			body["target_date"] = *p.TargetDate
		}
	}
	return c.api.do(ctx, http.MethodPatch, "/projects/"+pid+"/work-items/"+id+"/", body, nil)
}

func (c *Client) Create(ctx context.Context, n NewItem) (Item, error) {
	if c.stale() {
		return Item{}, ErrStale
	}
	body := map[string]any{"name": n.Name}
	if n.StateID != "" {
		body["state"] = n.StateID
	}
	if n.Priority != "" {
		body["priority"] = n.Priority
	}
	if n.DescriptionHTML != "" {
		body["description_html"] = n.DescriptionHTML
	}
	var ri rawItem
	if err := c.api.do(ctx, http.MethodPost, "/projects/"+n.ProjectID+"/work-items/", body, &ri); err != nil {
		return Item{}, err
	}
	rp, m, err := c.projectFor(ctx, n.ProjectID)
	if err != nil {
		return Item{}, err
	}
	return c.toItem(rp, m, ri), nil
}

func (c *Client) Comment(ctx context.Context, pid, id, html string) error {
	if c.stale() {
		return ErrStale
	}
	c.mu.Lock()
	delete(c.threads, id)
	c.mu.Unlock()
	return c.api.do(ctx, http.MethodPost, "/projects/"+pid+"/work-items/"+id+"/comments/", map[string]any{"comment_html": html}, nil)
}
