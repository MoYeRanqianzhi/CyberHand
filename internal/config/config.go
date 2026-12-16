// Package config keeps model capabilities separate from per-task observation choices.
package config

import (
	"bytes"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/url"
	"os"
	"path/filepath"
)

const (
	Continuous = "continuous"
	Single     = "single"
	OnDemand   = "on-demand"
	Skydive    = "skydive"
	JPEG       = "jpeg"
)

type Model struct {
	Model           string `json:"model"`
	SupportsSkydive bool   `json:"supports_skydive"`
	SkydiveURL      string `json:"skydive_url,omitempty"`
	ImageURL        string `json:"image_url,omitempty"`
	JPEGStreamURL   string `json:"jpeg_stream_url,omitempty"`
	APIKeyEnv       string `json:"api_key_env,omitempty"`
}

type Config struct {
	Default string           `json:"default"`
	Models  map[string]Model `json:"models"`
}

// Home is per user. Never discover a provider or credentials from an untrusted
// working directory, even when the caller runs inside a checked-out project.
func Home() (string, error) {
	if dir := os.Getenv("CYBERHAND_HOME"); dir != "" {
		if !filepath.IsAbs(dir) {
			return "", errors.New("CYBERHAND_HOME must be absolute")
		}
		return dir, nil
	}
	dir, err := os.UserConfigDir()
	if err != nil {
		return "", err
	}
	return filepath.Join(dir, "cyberhand"), nil
}

func Load(home, profile string) (Model, error) {
	var cfg Config
	data, err := os.ReadFile(filepath.Join(home, "config.json"))
	if err != nil {
		return Model{}, fmt.Errorf("read model config: %w", err)
	}
	d := json.NewDecoder(bytes.NewReader(data))
	d.DisallowUnknownFields()
	if err = d.Decode(&cfg); err != nil {
		return Model{}, fmt.Errorf("invalid model config: %w", err)
	}
	if d.Decode(new(any)) != io.EOF {
		return Model{}, errors.New("unexpected data after model config")
	}
	if profile == "" {
		profile = cfg.Default
	}
	m, ok := cfg.Models[profile]
	if !ok || profile == "" || m.Model == "" {
		return Model{}, errors.New("select a configured model profile")
	}
	return m, nil
}

// Route is the only place where continuous input chooses a transport. A failed
// Skydive connection must never send the same screen to a different endpoint.
func (m Model) Route(vision string) (string, error) {
	switch vision {
	case Continuous:
		if m.SupportsSkydive {
			return Skydive, endpoint(m.SkydiveURL, false)
		}
		if m.JPEGStreamURL != "" {
			return JPEG, endpoint(m.JPEGStreamURL, true)
		}
		return JPEG, endpoint(m.ImageURL, false)
	case Single, OnDemand:
		return vision, endpoint(m.ImageURL, false)
	default:
		return "", errors.New("vision must be continuous, single or on-demand")
	}
}

// Cleartext is reserved for local adapters and tests. Reject embedded account
// information so the provider URL is safe to identify independently of its key.
func endpoint(raw string, ws bool) error {
	u, err := url.Parse(raw)
	if err != nil || u.Hostname() == "" || u.User != nil || u.Fragment != "" || u.RawQuery != "" {
		return errors.New("missing or invalid endpoint for the selected model and vision mode")
	}
	scheme := "http"
	if ws {
		scheme = "ws"
	}
	if u.Scheme == scheme+"s" || (u.Scheme == scheme && (u.Hostname() == "localhost" || net.ParseIP(u.Hostname()).IsLoopback())) {
		return nil
	}
	return fmt.Errorf("model endpoint requires %ss outside loopback", scheme)
}

func (m Model) Key() (string, error) {
	if m.APIKeyEnv == "" {
		return "", nil
	}
	key := os.Getenv(m.APIKeyEnv)
	if key == "" {
		return "", errors.New("configured model API key variable is empty")
	}
	return key, nil
}
