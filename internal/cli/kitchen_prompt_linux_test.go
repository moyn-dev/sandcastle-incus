package cli

import (
	"fmt"
	"os"
	"os/signal"
	"syscall"
	"testing"
	"time"
	"unsafe"
)

func ioctl(file *os.File, request uintptr, argument unsafe.Pointer) error {
	if _, _, errno := syscall.Syscall(syscall.SYS_IOCTL, file.Fd(), request, uintptr(argument)); errno != 0 {
		return errno
	}
	return nil
}

// openTerminal opens a pseudo terminal: what a person types goes into the
// first file, and sc reads the second as its terminal.
func openTerminal(t *testing.T) (*os.File, *os.File) {
	t.Helper()
	keyboard, err := os.OpenFile("/dev/ptmx", os.O_RDWR|syscall.O_NOCTTY, 0)
	if err != nil {
		t.Skipf("no pseudo terminal here: %v", err)
	}
	t.Cleanup(func() { keyboard.Close() })
	var unlock, number int32
	if err := ioctl(keyboard, syscall.TIOCSPTLCK, unsafe.Pointer(&unlock)); err != nil {
		t.Skipf("no pseudo terminal here: %v", err)
	}
	if err := ioctl(keyboard, syscall.TIOCGPTN, unsafe.Pointer(&number)); err != nil {
		t.Skipf("no pseudo terminal here: %v", err)
	}
	terminal, err := os.OpenFile(fmt.Sprintf("/dev/pts/%d", number), os.O_RDWR|syscall.O_NOCTTY, 0)
	if err != nil {
		t.Skipf("no pseudo terminal here: %v", err)
	}
	t.Cleanup(func() { terminal.Close() })
	return keyboard, terminal
}

func echoes(t *testing.T, terminal *os.File) bool {
	t.Helper()
	var state syscall.Termios
	if err := ioctl(terminal, syscall.TCGETS, unsafe.Pointer(&state)); err != nil {
		t.Fatal(err)
	}
	return state.Lflag&syscall.ECHO != 0
}

// endInterruptedRead ends the read that an interrupted prompt leaves behind
// and waits until it is over. sc ends with it, but a test's process goes on:
// the read puts its terminal's echo back by the number of the file, which by
// then may be the next test's terminal.
func endInterruptedRead(t *testing.T, keyboard, terminal *os.File) {
	t.Helper()
	var state syscall.Termios
	if err := ioctl(terminal, syscall.TCGETS, unsafe.Pointer(&state)); err != nil {
		t.Fatal(err)
	}
	// With the echo off, its return shows that the read is over.
	state.Lflag &^= syscall.ECHO
	if err := ioctl(terminal, syscall.TCSETS, unsafe.Pointer(&state)); err != nil {
		t.Fatal(err)
	}
	if _, err := keyboard.WriteString("\n"); err != nil {
		t.Fatal(err)
	}
	for deadline := time.Now().Add(10 * time.Second); !echoes(t, terminal); time.Sleep(time.Millisecond) {
		if time.Now().After(deadline) {
			t.Fatal("the interrupted read never ended")
		}
	}
}

func TestCtrlCAtTheHiddenPromptPutsTheTerminalBack(t *testing.T) {
	// Until the prompt handles the signal itself, this keeps it from ending
	// the test.
	signals := make(chan os.Signal, 1)
	signal.Notify(signals, os.Interrupt)
	defer signal.Stop(signals)

	keyboard, terminal := openTerminal(t)
	if !echoes(t, terminal) {
		t.Fatal("a new terminal does not echo")
	}
	read := make(chan error, 1)
	go func() {
		_, err := readHidden(terminal)
		read <- err
	}()
	for waited := time.Duration(0); echoes(t, terminal); waited += time.Millisecond {
		if waited > 2*time.Second {
			t.Fatal("the prompt never turned the echo off")
		}
		time.Sleep(time.Millisecond)
	}

	if err := syscall.Kill(os.Getpid(), syscall.SIGINT); err != nil {
		t.Fatal(err)
	}

	select {
	case err := <-read:
		if err == nil {
			t.Fatal("an interrupted prompt returned a value")
		}
	case <-time.After(2 * time.Second):
		t.Fatalf("2s after SIGINT the prompt still reads, and the terminal echoes: %v", echoes(t, terminal))
	}
	if !echoes(t, terminal) {
		t.Fatal("after SIGINT the terminal's echo is still off")
	}
	endInterruptedRead(t, keyboard, terminal)
}

func TestTheHiddenPromptReadsALineWithoutEcho(t *testing.T) {
	keyboard, terminal := openTerminal(t)
	read := make(chan string, 1)
	go func() {
		typed, _ := readHidden(terminal)
		read <- typed
	}()
	for waited := time.Duration(0); echoes(t, terminal); waited += time.Millisecond {
		if waited > 2*time.Second {
			t.Fatal("the prompt never turned the echo off")
		}
		time.Sleep(time.Millisecond)
	}
	if _, err := keyboard.WriteString(testSecretValue + "\n"); err != nil {
		t.Fatal(err)
	}

	select {
	case typed := <-read:
		if typed != testSecretValue {
			t.Fatalf("typed %q, read %q", testSecretValue, typed)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("the prompt did not read the line")
	}
	if !echoes(t, terminal) {
		t.Fatal("after the line the terminal's echo is still off")
	}
}
