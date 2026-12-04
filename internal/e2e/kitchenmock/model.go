package kitchenmock

import (
	"encoding/json"
	"fmt"
	"net/http"
	"strings"
)

// messages is Anthropic's Messages API with one fixed answer, whole or streamed.
func (m *Mock) messages(w http.ResponseWriter, r *http.Request, info *requestInfo) {
	if r.Method != http.MethodPost {
		apiError(w, http.StatusMethodNotAllowed, "POST only")
		return
	}
	m.mu.Lock()
	key, reply, fail := m.seed.Model.APIKey, m.seed.Model.Reply, m.modelFail
	m.mu.Unlock()
	if fail != 0 {
		writeJSON(w, fail, map[string]any{"type": "error", "error": map[string]string{"type": "api_error", "message": "the mock model was told to fail"}})
		return
	}
	if reply == "" {
		reply = DefaultSeed().Model.Reply
	}
	given := r.Header.Get("x-api-key")
	if given == "" {
		given = tokenOf(r)
	}
	if key != "" && given != key {
		writeJSON(w, http.StatusUnauthorized, map[string]any{"type": "error", "error": map[string]string{"type": "authentication_error", "message": "invalid x-api-key"}})
		return
	}
	var req struct {
		Model    string `json:"model"`
		Stream   bool   `json:"stream"`
		Messages []struct {
			Role    string          `json:"role"`
			Content json.RawMessage `json:"content"`
		} `json:"messages"`
	}
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		writeJSON(w, http.StatusBadRequest, map[string]any{"type": "error", "error": map[string]string{"type": "invalid_request_error", "message": err.Error()}})
		return
	}
	if strings.HasSuffix(r.URL.Path, "/count_tokens") {
		writeJSON(w, http.StatusOK, map[string]int{"input_tokens": 10})
		return
	}
	prompt := ""
	if n := len(req.Messages); n > 0 {
		prompt = textOf(req.Messages[n-1].Content)
	}
	m.mu.Lock()
	m.modelCalls = append(m.modelCalls, ModelCall{Time: m.now(), Path: r.URL.Path, Model: req.Model, Stream: req.Stream, Prompt: prompt})
	m.mu.Unlock()
	info.detail = req.Model

	id := "msg_mock" + random(16)
	usage := map[string]int{"input_tokens": 10, "output_tokens": len(strings.Fields(reply))}
	if !req.Stream {
		writeJSON(w, http.StatusOK, map[string]any{
			"id": id, "type": "message", "role": "assistant", "model": req.Model,
			"content":     []any{map[string]string{"type": "text", "text": reply}},
			"stop_reason": "end_turn", "stop_sequence": nil, "usage": usage,
		})
		return
	}
	w.Header().Set("Content-Type", "text/event-stream")
	w.Header().Set("Cache-Control", "no-cache")
	event := func(name string, data any) {
		b, _ := json.Marshal(data)
		fmt.Fprintf(w, "event: %s\ndata: %s\n\n", name, b)
		if f, ok := w.(http.Flusher); ok {
			f.Flush()
		}
	}
	event("message_start", map[string]any{"type": "message_start", "message": map[string]any{
		"id": id, "type": "message", "role": "assistant", "model": req.Model, "content": []any{},
		"stop_reason": nil, "stop_sequence": nil, "usage": map[string]int{"input_tokens": 10, "output_tokens": 1},
	}})
	event("content_block_start", map[string]any{"type": "content_block_start", "index": 0, "content_block": map[string]string{"type": "text", "text": ""}})
	event("ping", map[string]string{"type": "ping"})
	for _, word := range strings.SplitAfter(reply, " ") {
		event("content_block_delta", map[string]any{"type": "content_block_delta", "index": 0, "delta": map[string]string{"type": "text_delta", "text": word}})
	}
	event("content_block_stop", map[string]any{"type": "content_block_stop", "index": 0})
	event("message_delta", map[string]any{"type": "message_delta", "delta": map[string]any{"stop_reason": "end_turn", "stop_sequence": nil}, "usage": map[string]int{"output_tokens": usage["output_tokens"]}})
	event("message_stop", map[string]string{"type": "message_stop"})
}

// textOf is a message's text, whether its content is a string or a list of blocks.
func textOf(content json.RawMessage) string {
	var s string
	if json.Unmarshal(content, &s) == nil {
		return s
	}
	var blocks []struct {
		Type string `json:"type"`
		Text string `json:"text"`
	}
	_ = json.Unmarshal(content, &blocks)
	var parts []string
	for _, b := range blocks {
		if b.Type == "text" {
			parts = append(parts, b.Text)
		}
	}
	return strings.Join(parts, "\n")
}
