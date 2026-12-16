package session

import (
	"context"
	"path/filepath"
	"testing"
)

func TestSelectionAndIsolation(t *testing.T) {
	home := t.TempDir()
	run := func(sel Selector) *Session {
		t.Helper()
		s, err := Open(context.Background(), home, sel)
		if err != nil {
			t.Fatal(err)
		}
		if err = s.Record("user", "open the editor"); err != nil {
			t.Fatal(err)
		}
		if err = s.Close(); err != nil {
			t.Fatal(err)
		}
		return s
	}
	sel := Selector{Caller: "a", Dir: home}
	a := run(sel)
	b := run(sel)
	if a.ID == b.ID {
		t.Fatal("default invocation reused a task")
	}
	sel.Continue = true
	sel.Dir = filepath.Join(home, "other")
	sel.EnvID = a.ID
	if got := run(sel); got.ID != b.ID || len(got.History) != 2 {
		t.Fatal("wrong continuation", got.ID)
	}
	sel.Caller = "b"
	sel.Dir = home
	if _, err := Open(context.Background(), home, sel); err == nil {
		t.Fatal("crossed caller boundary")
	}
	sel.Caller = ""
	if got := run(sel); got.ID != b.ID {
		t.Fatal("wrong directory continuation")
	}
	sel.Continue = false
	if got := run(sel); got.ID != a.ID {
		t.Fatal("env ignored")
	}
	sel.ID = b.ID
	if got := run(sel); got.ID != b.ID {
		t.Fatal("explicit ID lost to env")
	}
	sel.Continue = true
	if _, err := Open(context.Background(), home, sel); err == nil {
		t.Fatal("ambiguous flags")
	}
}

func TestIDAndLock(t *testing.T) {
	home := t.TempDir()
	ctx := context.Background()
	for _, bad := range []string{"../x", "{1234}", "00000000-0000-0000-0000-000000000000"} {
		if _, err := Open(ctx, home, Selector{ID: bad}); err == nil {
			t.Fatal("created or opened missing ID", bad)
		}
	}
	s, err := Open(ctx, home, Selector{})
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	if _, err := Open(ctx, home, Selector{}); err == nil {
		t.Fatal("two writers have control")
	}
	if got := Caller(func(k string) string {
		return map[string]string{"CODEX_THREAD_ID": "one", "CODEX_SESSION_ID": "parent"}[k]
	}); got != "CODEX_THREAD_ID:one" {
		t.Fatal(got)
	}
}
