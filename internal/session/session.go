// Package session stores one local conversation per task. A caller's thread and
// current directory are lookup keys only and never double as a task identifier.
package session

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"time"

	"github.com/gofrs/flock"
	"github.com/google/uuid"
)

type Selector struct {
	ID                 string
	Continue           bool
	EnvID, Caller, Dir string
}
type metadata struct {
	ID     string `json:"session"`
	Caller string `json:"caller,omitempty"`
	Dir    string `json:"dir"`
}
type Entry struct {
	Role string `json:"role"`
	Text string `json:"text"`
}
type Session struct {
	ID      string
	History []Entry
	file    *os.File
	lock    *flock.Flock
}

// Prefer a thread-specific ID over a root conversation. Prefix the client name
// because two agents can use the same identifier format or share a directory.
func Caller(get func(string) string) string {
	for _, key := range []string{"CODEX_THREAD_ID", "CODEX_SESSION_ID", "PI_SESSION_ID", "OPENCODE_SESSION_ID", "CLAUDE_CODE_SESSION_ID", "GEMINI_SESSION_ID"} {
		if v := get(key); v != "" {
			return key + ":" + v
		}
	}
	return ""
}

func validID(id string) bool {
	parsed, err := uuid.Parse(id)
	return err == nil && parsed.String() == id
}

func Open(ctx context.Context, home string, s Selector) (*Session, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if s.ID != "" && s.Continue {
		return nil, errors.New("--session and --continue are mutually exclusive")
	}
	if !s.Continue && s.ID == "" {
		s.ID = s.EnvID
	}
	if s.ID != "" && !validID(s.ID) {
		return nil, errors.New("invalid CyberHand session ID")
	}
	dir, err := filepath.Abs(s.Dir)
	if err != nil {
		return nil, err
	}
	if real, e := filepath.EvalSymlinks(dir); e == nil {
		dir = real
	}
	if runtime.GOOS == "windows" {
		dir = strings.ToLower(dir)
	}
	s.Dir = dir
	root := filepath.Join(home, "sessions")
	if err = os.MkdirAll(root, 0700); err != nil {
		return nil, err
	}
	// One desktop has one keyboard and pointer. Keep the lock for the entire turn
	// so a second CLI process cannot interleave input or resume a partial record.
	lock := flock.New(filepath.Join(home, "desktop.lock"))
	ok, err := lock.TryLock()
	if err != nil {
		return nil, err
	}
	if !ok {
		return nil, errors.New("desktop is busy")
	}
	session, err := openLocked(root, s)
	if err != nil {
		_ = lock.Close()
		return nil, err
	}
	session.lock = lock
	return session, nil
}

func openLocked(root string, s Selector) (*Session, error) {
	if s.Continue {
		id, err := latest(root, s)
		if err != nil {
			return nil, err
		}
		s.ID = id
	}
	create := s.ID == ""
	flags := os.O_RDWR | os.O_APPEND
	if create {
		s.ID = uuid.NewString()
		flags |= os.O_CREATE | os.O_EXCL
	}
	f, err := os.OpenFile(filepath.Join(root, s.ID+".jsonl"), flags, 0600)
	if err != nil {
		return nil, fmt.Errorf("open task: %w", err)
	}
	result := &Session{ID: s.ID, file: f}
	if create {
		err = json.NewEncoder(f).Encode(metadata{s.ID, s.Caller, s.Dir})
	} else {
		dec := json.NewDecoder(f)
		var meta metadata
		if err = dec.Decode(&meta); err == nil && meta.ID != s.ID {
			err = errors.New("session ID mismatch")
		}
		for err == nil {
			var item Entry
			err = dec.Decode(&item)
			if err == io.EOF {
				err = nil
				break
			}
			if err == nil {
				result.History = append(result.History, item)
			}
		}
	}
	if err != nil {
		f.Close()
		return nil, fmt.Errorf("read/write task: %w", err)
	}
	return result, nil
}

// Read only the first line when selecting a task. A recognized caller with no
// match must not pick up the history of a neighboring agent in the same folder.
func latest(root string, s Selector) (string, error) {
	entries, err := os.ReadDir(root)
	if err != nil {
		return "", err
	}
	var last time.Time
	var id string
	for _, entry := range entries {
		if !entry.Type().IsRegular() || !strings.HasSuffix(entry.Name(), ".jsonl") {
			continue
		}
		info, err := entry.Info()
		if err != nil {
			return "", err
		}
		if info.ModTime().Before(last) {
			continue
		}
		f, err := os.Open(filepath.Join(root, entry.Name()))
		if err != nil {
			return "", err
		}
		line, err := bufio.NewReader(f).ReadBytes('\n')
		f.Close()
		var m metadata
		if err != nil || json.Unmarshal(line, &m) != nil || m.ID+".jsonl" != entry.Name() || !validID(m.ID) {
			continue
		}
		if (s.Caller != "" && s.Caller == m.Caller) || (s.Caller == "" && m.Dir == s.Dir) {
			id, last = m.ID, info.ModTime()
		}
	}
	if id == "" {
		return "", errors.New("no matching task to continue; specify --session or start a new task")
	}
	return id, nil
}

// Record only text and outcomes. Fresh observations are transient and cannot be
// accidentally included as historical images in a later model request.
func (s *Session) Record(role, text string) error {
	item := Entry{role, text}
	if err := json.NewEncoder(s.file).Encode(item); err != nil {
		return err
	}
	s.History = append(s.History, item)
	return nil
}

func (s *Session) Close() error { return errors.Join(s.file.Close(), s.lock.Close()) }
