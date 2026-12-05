// Command kitchenterminal opens a Kitchen web terminal the way the terminal page does and
// checks one round trip: it resizes the pty, runs one line in the Box's shell, waits for the
// expected output, and leaves. It is what the Kitchen e2e drives the terminal with; no browser
// is involved.
//
//	curl -c jar -d token=... -d login=... -d read=org/repo https://kitchen.example/auth/simulate
//	go run ./internal/e2e/kitchenterminal -url https://kitchen.example -box alice-repo-7 \
//	  -cookies jar -run 'echo kitchen-$((6*7))' -expect kitchen-42
//
// Exit status 0 means: the socket opened, the shell reported the pty size that was sent, the
// expected text came back, and after `exit` the socket closed with code 1000. A refused
// handshake prints the HTTP status and body and exits 1.
package main

import (
	"bufio"
	"crypto/tls"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"strings"
	"time"

	"github.com/gorilla/websocket"
)

func main() {
	if err := run(os.Args[1:], os.Stdout); err != nil {
		fmt.Fprintln(os.Stderr, "kitchenterminal:", err)
		os.Exit(1)
	}
}

type options struct {
	kitchen  string
	box      string
	cookies  string
	origin   string
	line     string
	expect   string
	cols     int
	rows     int
	timeout  time.Duration
	insecure bool
}

func run(args []string, out io.Writer) error {
	var o options
	flags := flag.NewFlagSet("kitchenterminal", flag.ContinueOnError)
	flags.StringVar(&o.kitchen, "url", "", "the Kitchen's URL, as in its APP_URL")
	flags.StringVar(&o.box, "box", "", "the Box's name")
	flags.StringVar(&o.cookies, "cookies", "", "a curl cookie jar holding the signed-in session")
	flags.StringVar(&o.origin, "origin", "", "the Origin header; default: -url")
	flags.StringVar(&o.line, "run", "echo kitchen-$((6*7))", "one line to run in the Box's shell")
	flags.StringVar(&o.expect, "expect", "kitchen-42", "text the line must print")
	flags.IntVar(&o.cols, "cols", 100, "columns to resize the pty to")
	flags.IntVar(&o.rows, "rows", 40, "rows to resize the pty to")
	flags.DurationVar(&o.timeout, "timeout", 30*time.Second, "how long the whole round trip may take")
	flags.BoolVar(&o.insecure, "insecure", false, "accept any TLS certificate, as for Let's Encrypt staging")
	if err := flags.Parse(args); err != nil {
		return err
	}
	if o.kitchen == "" || o.box == "" || o.cookies == "" {
		return errors.New("-url, -box and -cookies are required")
	}

	kitchen, err := url.Parse(strings.TrimRight(o.kitchen, "/"))
	if err != nil {
		return err
	}
	if o.origin == "" {
		o.origin = kitchen.String()
	}
	cookie, err := cookieHeader(o.cookies, kitchen.Hostname())
	if err != nil {
		return err
	}
	socket := *kitchen
	socket.Scheme = map[string]string{"https": "wss", "http": "ws"}[kitchen.Scheme]
	socket.Path = "/boxes/" + o.box + "/terminal/socket"

	dialer := websocket.Dialer{
		HandshakeTimeout: o.timeout,
		TLSClientConfig:  &tls.Config{InsecureSkipVerify: o.insecure},
	}
	conn, response, err := dialer.Dial(socket.String(), http.Header{"Origin": {o.origin}, "Cookie": {cookie}})
	if err != nil {
		if response != nil {
			body, _ := io.ReadAll(io.LimitReader(response.Body, 512))
			return fmt.Errorf("the socket was refused: HTTP %d %s", response.StatusCode, strings.TrimSpace(string(body)))
		}
		return err
	}
	defer conn.Close()
	_ = conn.SetReadDeadline(time.Now().Add(o.timeout))

	resize, _ := json.Marshal(map[string]int{"cols": o.cols, "rows": o.rows})
	if err := conn.WriteMessage(websocket.TextMessage, resize); err != nil {
		return err
	}
	// The marker is split in the typed line, so the echo of the line itself cannot match it.
	size := fmt.Sprintf("size-%d-%d", o.rows, o.cols)
	typed := "echo \"size-$(stty size | tr ' ' '-')\"; " + o.line + "\n"
	if err := conn.WriteMessage(websocket.BinaryMessage, []byte(typed)); err != nil {
		return err
	}

	var seen strings.Builder
	for !strings.Contains(seen.String(), size) || !strings.Contains(seen.String(), o.expect) {
		kind, data, err := conn.ReadMessage()
		if err != nil {
			return fmt.Errorf("waiting for %q and %q: %w; the shell printed: %q", size, o.expect, err, seen.String())
		}
		if kind == websocket.BinaryMessage {
			seen.Write(data)
		}
	}
	fmt.Fprintf(out, "resized to %d rows, %d columns; %q printed %q\n", o.rows, o.cols, o.line, o.expect)

	if err := conn.WriteMessage(websocket.BinaryMessage, []byte("exit\n")); err != nil {
		return err
	}
	for {
		_, _, err := conn.ReadMessage()
		if err == nil {
			continue
		}
		var closed *websocket.CloseError
		if !errors.As(err, &closed) {
			return fmt.Errorf("after exit, the socket did not close cleanly: %w", err)
		}
		fmt.Fprintf(out, "closed with %d %q\n", closed.Code, closed.Text)
		if closed.Code != websocket.CloseNormalClosure {
			return fmt.Errorf("after exit, the socket closed with %d, not 1000", closed.Code)
		}
		return nil
	}
}

// cookieHeader reads a curl cookie jar (Netscape format) and returns the Cookie header for host.
func cookieHeader(jar, host string) (string, error) {
	file, err := os.Open(jar)
	if err != nil {
		return "", err
	}
	defer file.Close()

	var cookies []string
	lines := bufio.NewScanner(file)
	lines.Buffer(make([]byte, 0, 64*1024), 1024*1024)
	for lines.Scan() {
		line := strings.TrimPrefix(lines.Text(), "#HttpOnly_")
		fields := strings.Split(line, "\t")
		if strings.HasPrefix(line, "#") || len(fields) != 7 {
			continue
		}
		if domain := strings.TrimPrefix(fields[0], "."); domain != host && !strings.HasSuffix(host, "."+domain) {
			continue
		}
		cookies = append(cookies, fields[5]+"="+fields[6])
	}
	if err := lines.Err(); err != nil {
		return "", err
	}
	if len(cookies) == 0 {
		return "", fmt.Errorf("%s holds no cookie for %s: sign in first", jar, host)
	}
	return strings.Join(cookies, "; "), nil
}
