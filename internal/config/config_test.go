package config

import (
	"os"
	"path/filepath"
	"testing"
)

func TestRoute(t *testing.T) {
	for _, capable := range []bool{false, true} {
		m := Model{Model: "gpt-6.1-terra", SupportsSkydive: capable, ImageURL: "https://example.test/image", SkydiveURL: "https://example.test/rtc"}
		for _, v := range []string{Continuous, Single, OnDemand} {
			want := v
			if v == Continuous {
				want = JPEG
				if capable {
					want = Skydive
				}
			}
			if got, err := m.Route(v); err != nil || got != want {
				t.Fatal(capable, v, got, err)
			}
		}
		if _, err := m.Route(Skydive); err == nil {
			t.Fatal("CLI selected a transport directly")
		}
		m.ImageURL = ""
		m.SkydiveURL = ""
		if _, err := m.Route(Continuous); err == nil {
			t.Fatal("missing endpoint accepted")
		}
	}
}

func TestEndpoint(t *testing.T) {
	for _, u := range []string{"http://example.test", "https://x:y@example.test", "file:///etc/foo", "https://localhost/?key=x", "ws://localhost"} {
		if endpoint(u, false) == nil {
			t.Fatal(u)
		}
	}
	if endpoint("ws://127.0.0.1:9000", true) != nil {
		t.Fatal("local adapter rejected")
	}
}

func TestProfile(t *testing.T) {
	dir := t.TempDir()
	p := filepath.Join(dir, "config.json")
	if err := os.WriteFile(p, []byte(`{"default":"main","models":{"main":{"model":"gpt-6.1-terra","supports_skydive":true,"image_url":"https://example.test"}}}`), 0600); err != nil {
		t.Fatal(err)
	}
	m, err := Load(dir, "")
	if err != nil || !m.SupportsSkydive {
		t.Fatal(m, err)
	}
	if _, err = m.Route(Continuous); err == nil {
		t.Fatal("silently fell back to image API")
	}
	if _, err = Load(dir, "other"); err == nil {
		t.Fatal("unknown model accepted")
	}
}
