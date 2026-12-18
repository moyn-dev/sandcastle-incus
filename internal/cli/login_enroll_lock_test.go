package cli

import (
	"context"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
	scconfig "github.com/moyn-dev/sandcastle-incus/internal/config"
)

// pollSignalDeviceClient answers one approving poll and reports each poll's request on a channel, so a test can
// see from another goroutine whether, and with what, the login polled.
type pollSignalDeviceClient struct {
	polled chan authapp.DevicePollRequest
}

func (c *pollSignalDeviceClient) Start(context.Context) (authapp.DeviceStartResult, error) {
	return authapp.DeviceStartResult{DeviceCode: "device", UserCode: "ABCD-1234", VerificationURI: "https://auth.example.com/device", Interval: 1}, nil
}

func (c *pollSignalDeviceClient) Poll(_ context.Context, _ string, request authapp.DevicePollRequest) (authapp.DevicePollResult, error) {
	c.polled <- request
	return authapp.DevicePollResult{
		Status:            authapp.DeviceStatusApproved,
		UserKey:           "octocat",
		Token:             "token",
		RemoteName:        "sandcastle-octocat",
		AccessibleTenants: []string{"octocat"},
	}, nil
}

func (c *pollSignalDeviceClient) DebugApprove(context.Context, string) error { return nil }

func (c *pollSignalDeviceClient) SimulateApprove(context.Context, string, string, string) error {
	return nil
}

// A login started while another login on this computer is enrolling waits for it, and then sends the client
// certificate that enrollment created, so its install adds its projects to the shared trust entry.
func TestLoginWaitsForParallelEnrollmentAndSendsItsCertificate(t *testing.T) {
	useLoginHomeForTest(t)
	other := newLoginEnrollLock(io.Discard)
	if err := other.Lock(context.Background()); err != nil {
		t.Fatal(err)
	}

	device := &pollSignalDeviceClient{polled: make(chan authapp.DevicePollRequest, 4)}
	done := make(chan error, 1)
	go func() {
		_, _, err := executeForTestWithConfigAndStderr(t, commandConfig{
			name:        "sandcastle",
			adminConfig: idempotentLoginAdminConfig(),
			authDevice:  device,
			loginRemote: &fakeLoginRemoteInstaller{},
		}, "login", "https://auth.example.com", "--force", "--skip-setup", "--no-ssh-key")
		done <- err
	}()

	select {
	case <-device.polled:
		t.Fatal("the login polled while another login held the enrollment")
	case err := <-done:
		t.Fatalf("the login ended while another login held the enrollment: %v", err)
	case <-time.After(500 * time.Millisecond):
	}

	// The other login's enrollment adopts the shared Incus dir as addIncusRemoteWithToken does, creates the
	// client certificate there, then ends.
	const pem = "-----BEGIN CERTIFICATE-----\nshared\n-----END CERTIFICATE-----"
	scconfig.AdoptNativeIncusDirIfChosen()
	incusDir := scconfig.SharedIncusDir()
	if err := os.MkdirAll(incusDir, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(incusDir, "client.crt"), []byte(pem+"\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	other.Unlock()

	select {
	case request := <-device.polled:
		if strings.TrimSpace(request.ClientCertificatePEM) != pem {
			t.Fatalf("poll sent client certificate %q, want the one the other enrollment created", request.ClientCertificatePEM)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("the login did not poll after the other login finished")
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}

	// The login released the lock when it ended.
	next := newLoginEnrollLock(io.Discard)
	ctx, cancel := context.WithTimeout(context.Background(), time.Second)
	defer cancel()
	if err := next.Lock(ctx); err != nil {
		t.Fatalf("the lock is still held after the login ended: %v", err)
	}
	next.Unlock()
}
