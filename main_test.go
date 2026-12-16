package main

import (
	"context"
	"strings"
	"testing"
)

func TestDirectArguments(t *testing.T) {
	for _, args := range [][]string{{"drag", "3", "1", "5", "8"}, {"click", "0", "0", "right"}, {"text", "local text"}, {"screenshot"}, {"scroll", "0", "-1"}} {
		a, _, err := parseDirect(args)
		if err != nil {
			t.Fatal(args, err)
		}
		if strings.Contains(a.Summary(), "local text") {
			t.Fatal("typed text leaked")
		}
	}
	for _, s := range []string{"click 1", "click X 12", "screenshot a b", "exec a b", "wait -"} {
		if _, _, err := parseDirect(strings.Fields(s)); err == nil {
			t.Fatal(s)
		}
	}
	if execute(context.Background(), []string{"direct", "--skydive", "click", "0", "0"}, &result{}) == nil {
		t.Fatal("unexpected flag accepted")
	}
}
