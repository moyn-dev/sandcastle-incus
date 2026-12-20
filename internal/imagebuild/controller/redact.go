package controller

import (
	"regexp"
	"strings"
	"unicode"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/api"
)

// secretPatterns match what a build's output or an upstream error could carry that a client must not see:
// credentials in URLs, authorization headers, GitHub tokens and key=value secrets.
var secretPatterns = []*regexp.Regexp{
	regexp.MustCompile(`(?i)(authorization:\s*)\S.*`),
	regexp.MustCompile(`(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]{8,}`),
	regexp.MustCompile(`\b(gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})`),
	regexp.MustCompile(`(://)[^/\s:@]+:[^/\s@]+@`),
	regexp.MustCompile(`(?i)\b((?:password|passwd|token|secret|api[_-]?key|access[_-]?key)\s*[=:]\s*)\S+`),
	regexp.MustCompile(`-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(-----END [A-Z ]*PRIVATE KEY-----|$)`),
}

// Redact makes one line safe to show a client: secrets are replaced, control characters other than a tab are
// dropped and the line is cut to api.MaxMessageBytes.
func Redact(s string) string {
	for i, re := range secretPatterns {
		switch i {
		case 0, 4:
			s = re.ReplaceAllString(s, "${1}[redacted]")
		case 3:
			s = re.ReplaceAllString(s, "${1}[redacted]@")
		default:
			s = re.ReplaceAllString(s, "[redacted]")
		}
	}
	s = strings.Map(func(r rune) rune {
		if r != '\t' && unicode.IsControl(r) {
			return -1
		}
		return r
	}, s)
	if len(s) > api.MaxMessageBytes {
		s = strings.ToValidUTF8(s[:api.MaxMessageBytes], "") + "…"
	}
	return s
}
