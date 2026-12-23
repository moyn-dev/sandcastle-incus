package cli

import (
	"encoding/json"
	"strings"
	"testing"
)

func TestHistoryTextNamesAPackTurnedOffOnTheBox(t *testing.T) {
	var history kitchenHistory
	raw := `{"machine":"m","box_id":"b","launches":[{"job":7,"outcome":"done","ended_at":"t","before_at":"s","read_after":true,
		"changes":[{"group":"skill packs","name":"ponytail","from":"5.4.0","to":null,"turned":"off"},
		{"group":"skill packs","name":"pstack","from":"1.0.0","to":"1.0.1"}],"differences":[]}]}`
	if err := json.Unmarshal([]byte(raw), &history); err != nil {
		t.Fatal(err)
	}
	text := historyText(history)
	if !strings.Contains(text, "ponytail") || !strings.Contains(text, "(turned off on this Box)") {
		t.Fatalf("history text lacks the turned pack:\n%s", text)
	}
	if strings.Count(text, "on this Box") != 1 {
		t.Fatalf("only the turned pack is marked:\n%s", text)
	}
}
