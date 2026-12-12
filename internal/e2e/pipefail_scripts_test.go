package e2e

import (
	"bufio"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"
)

// Under pipefail, a reader that stops early (grep -q, grep -m, head, awk exit)
// makes a writer that is still writing die of SIGPIPE, and the pipeline fails
// although the reader found what it wanted (#373). A writer that is echo or
// printf writes its one string before the reader starts, so it is allowed.
var (
	earlyGrep = regexp.MustCompile(`^grep(\s+-[a-zA-Z0-9]+)*?\s+(-[a-zA-Z]*[qm]|--quiet|--silent|--max-count)`)
	earlyHead = regexp.MustCompile(`^head(\s+-n\s*\d+|\s+-\d+)?\s*(['")]|$|;|\|)`)
	earlyAwk  = regexp.MustCompile(`^awk\b.*\bexit\b`)
	oneWrite  = regexp.MustCompile(`(^|&&|;|\(|\bif\s|\belif\s|\buntil\s|\bwhile\s|!)\s*(echo|printf)\b[^;&(]*$`)
)

func TestScriptsUnderPipefailReadPipesToTheEnd(t *testing.T) {
	root := filepath.Join("..", "..")
	var files []string
	for _, dir := range []string{"scripts", "images", "sc-edge"} {
		filepath.WalkDir(filepath.Join(root, dir), func(path string, d os.DirEntry, err error) error {
			if err == nil && !d.IsDir() && strings.HasSuffix(path, ".sh") {
				files = append(files, path)
			}
			return nil
		})
	}
	files = append(files, filepath.Join(root, "install.sh"))

	for _, path := range files {
		data, err := os.ReadFile(path)
		if err != nil {
			t.Fatal(err)
		}
		// The Kitchen E2E steps run in the pipefail shells of scripts/kitchen-e2e/lib.sh.
		if !strings.Contains(string(data), "pipefail") && !strings.Contains(path, filepath.Join("scripts", "kitchen-e2e")) {
			continue
		}
		scanner := bufio.NewScanner(strings.NewReader(string(data)))
		scanner.Buffer(make([]byte, 1<<20), 1<<20)
		for n := 1; scanner.Scan(); n++ {
			line := scanner.Text()
			if strings.HasPrefix(strings.TrimSpace(line), "#") {
				continue
			}
			segments := splitPipes(line)
			for i := 1; i < len(segments); i++ {
				reader := strings.TrimSpace(segments[i])
				if !earlyGrep.MatchString(reader) && !earlyHead.MatchString(reader) && !earlyAwk.MatchString(reader) {
					continue
				}
				if oneWrite.MatchString(segments[i-1]) {
					continue
				}
				rel, _ := filepath.Rel(root, path)
				t.Errorf("%s:%d: %q stops reading early under pipefail; use grep -c … >/dev/null, sed -n 1p, or awk without exit", rel, n, reader)
			}
		}
	}
}

// splitPipes splits a line at each single | and leaves || alone.
func splitPipes(line string) []string {
	var segments []string
	start := 0
	for i := 0; i < len(line); i++ {
		if line[i] != '|' {
			continue
		}
		if i+1 < len(line) && line[i+1] == '|' {
			i++
			continue
		}
		segments = append(segments, line[start:i])
		start = i + 1
	}
	return append(segments, line[start:])
}
