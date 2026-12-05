package kitchenmock

import (
	"encoding/json"
	"net/http"
)

// mcp is the brain's MCP endpoint over streamable HTTP, answering in plain JSON: initialize,
// tools/list, and the put_page and get_page tools.
func (m *Mock) mcp(w http.ResponseWriter, r *http.Request, info *requestInfo) {
	if r.Method != http.MethodPost {
		w.WriteHeader(http.StatusMethodNotAllowed)
		return
	}
	m.mu.Lock()
	token, fail := m.seed.Brain.Token, m.brainFail
	m.mu.Unlock()
	if fail != 0 {
		writeJSON(w, fail, map[string]string{"error": "the mock brain was told to fail"})
		return
	}
	if token != "" && tokenOf(r) != token {
		w.Header().Set("WWW-Authenticate", `Bearer realm="brain"`)
		writeJSON(w, http.StatusUnauthorized, map[string]string{"error": "invalid_token"})
		return
	}
	var msg struct {
		ID     json.RawMessage `json:"id"`
		Method string          `json:"method"`
		Params struct {
			ProtocolVersion string         `json:"protocolVersion"`
			Name            string         `json:"name"`
			Arguments       map[string]any `json:"arguments"`
		} `json:"params"`
	}
	if err := json.NewDecoder(r.Body).Decode(&msg); err != nil {
		writeJSON(w, http.StatusBadRequest, rpcError(nil, -32700, "parse error"))
		return
	}
	info.detail = msg.Method
	if len(msg.ID) == 0 {
		w.WriteHeader(http.StatusAccepted)
		return
	}
	session := r.Header.Get("Mcp-Session-Id")
	if msg.Method != "initialize" {
		m.mu.Lock()
		known := m.mcpSessions[session]
		m.mu.Unlock()
		if !known {
			writeJSON(w, http.StatusNotFound, rpcError(msg.ID, -32001, "unknown Mcp-Session-Id"))
			return
		}
	}
	ok := func(result any) {
		writeJSON(w, http.StatusOK, map[string]any{"jsonrpc": "2.0", "id": msg.ID, "result": result})
	}
	text := func(s string, isError bool) map[string]any {
		return map[string]any{"content": []any{map[string]string{"type": "text", "text": s}}, "isError": isError}
	}
	switch msg.Method {
	case "initialize":
		session = random(24)
		m.mu.Lock()
		m.mcpSessions[session] = true
		m.mu.Unlock()
		version := msg.Params.ProtocolVersion
		if version == "" {
			version = "2025-06-18"
		}
		w.Header().Set("Mcp-Session-Id", session)
		ok(map[string]any{"protocolVersion": version, "capabilities": map[string]any{"tools": map[string]any{}},
			"serverInfo": map[string]string{"name": "kitchen-mock brain", "version": "1"}})
	case "tools/list":
		ok(map[string]any{"tools": []any{
			map[string]any{"name": "put_page", "description": "Write a page.", "inputSchema": map[string]any{"type": "object",
				"properties": map[string]any{"slug": map[string]string{"type": "string"}, "content": map[string]string{"type": "string"}},
				"required":   []string{"slug", "content"}}},
			map[string]any{"name": "get_page", "description": "Read a page.", "inputSchema": map[string]any{"type": "object",
				"properties": map[string]any{"slug": map[string]string{"type": "string"}}, "required": []string{"slug"}}},
		}})
	case "tools/call":
		slug, _ := msg.Params.Arguments["slug"].(string)
		switch msg.Params.Name {
		case "put_page":
			content, _ := msg.Params.Arguments["content"].(string)
			if slug == "" || content == "" {
				ok(text("put_page needs slug and content", true))
				return
			}
			m.mu.Lock()
			m.pages = append(m.pages, Page{Time: m.now(), Slug: slug, Content: content, Arguments: msg.Params.Arguments})
			m.mu.Unlock()
			info.detail = "put_page " + slug
			ok(text("wrote "+slug, false))
		case "get_page":
			m.mu.Lock()
			var found *Page
			for i := range m.pages {
				if m.pages[i].Slug == slug {
					found = &m.pages[i]
				}
			}
			var content string
			if found != nil {
				content = found.Content
			}
			m.mu.Unlock()
			if found == nil {
				ok(text("no page "+slug, true))
				return
			}
			ok(text(content, false))
		default:
			writeJSON(w, http.StatusOK, rpcError(msg.ID, -32602, "unknown tool "+msg.Params.Name))
		}
	default:
		writeJSON(w, http.StatusOK, rpcError(msg.ID, -32601, "method not found"))
	}
}

func rpcError(id json.RawMessage, code int, message string) map[string]any {
	return map[string]any{"jsonrpc": "2.0", "id": id, "error": map[string]any{"code": code, "message": message}}
}
