package desktop

import (
	"errors"
	"image"
	"reflect"
	"testing"
)

func TestBoundary(t *testing.T) {
	for _, a := range []Action{{Type: "click"}, {Type: "drag", At: []int{1, 1}}, {Type: "move", At: []int{-1, 0}}, {Type: "click", At: []int{640, 0}}, {Type: "wait", MS: 60001}, {Type: "scroll", DY: 500}, {Type: "exec"}} {
		if a.Validate(image.Pt(640, 480)) == nil {
			t.Fatal(a)
		}
	}
	if err := (Action{Type: "click", At: []int{639, 479}}).Validate(image.Pt(640, 480)); err != nil {
		t.Fatal(err)
	}
}
func TestReleaseAfterError(t *testing.T) {
	lookup := func(k string) (uint16, error) { return uint16(k[0]), nil }
	var events []int
	send := func(k uint16, down bool) error {
		if k == 'c' {
			return errors.New("rejected")
		}
		v := int(k)
		if !down {
			v = -v
		}
		events = append(events, v)
		return nil
	}
	if chord("A+B+C", lookup, send) == nil || !reflect.DeepEqual(events, []int{'a', 'b', -'b', -'a'}) {
		t.Fatal(events)
	}
}
