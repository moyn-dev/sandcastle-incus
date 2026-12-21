// Command driver is a test-only process driver for the image build store.
// live.sh runs many of these against one on-disk database to race
// submitters, kill a claimant after each durable transition and restart.
// It is not part of any shipped binary.
//
//	driver seed     DB              record a previous good version for the key
//	driver submit   DB REQUEST_ID   submit a refresh for the key, print the outcome
//	driver claim    DB OWNER HANG   claim and drive the job to ready, printing
//	                                "durable <step>" after each commit; after step
//	                                HANG it blocks until killed (0 = never)
//	driver recover  DB              wait for lapsed leases, recover, finish the job
//	driver perf     DB N            sequential batch of N builds plus a log flood
package main

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"strconv"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/imagebuild/store"
)

var scope = store.Scope{Install: "live", Tenant: "acme", LaunchProject: "kitchen-launch", GitHubHost: "github.com", RepositoryID: 472}

var limits = store.Limits{
	MaxActiveJobsPerScope: 4,
	MaxSpoolBytes:         1 << 20,
	MaxScopeSpoolBytes:    1 << 22,
	LogCapBytes:           64 << 10,
	MaxRequeues:           10,
	OwnerLease:            time.Second,
	SpoolTTL:              time.Hour,
	JobTimeout:            time.Hour,
}

func key(s string) store.BuildKey {
	sum := sha256.Sum256([]byte(s))
	return store.BuildKey(hex.EncodeToString(sum[:]))
}

var liveKey = key("live")

func request(id string, k store.BuildKey, refresh bool) store.Request {
	return store.Request{
		RequestID: id, Key: k, Refresh: refresh,
		PinnedPlan: []byte(`{"pinned":true}`),
		Input:      store.SpoolInput{Path: "/spool/" + id, SHA256: "sha256:" + id, Size: 512},
		Resources:  `{"cpu":2}`,
	}
}

func verified(fp string) store.Verified {
	return store.Verified{Fingerprint: fp, RecipeSHA256: "recipe", ContextDigest: "ctx", ResolvedSources: "[]",
		Architecture: "x86_64", ContractVersion: 1, BuiltFromCommit: "c0ffee", VerificationReportDigest: "report"}
}

func main() {
	if err := run(context.Background(), os.Args[1:]); err != nil {
		fmt.Fprintln(os.Stderr, "driver:", err)
		os.Exit(1)
	}
}

func run(ctx context.Context, args []string) error {
	if len(args) < 2 {
		return errors.New("usage: driver seed|submit|claim|recover|perf DB ...")
	}
	s, err := store.Open(ctx, args[1], store.Options{Limits: limits})
	if err != nil {
		return err
	}
	defer s.Close()
	switch args[0] {
	case "seed":
		if _, err := s.Submit(ctx, scope, request("seed", liveKey, false)); err != nil {
			return err
		}
		return drive(ctx, s, "seed", "fp-prev", 0)
	case "submit":
		out, err := s.Submit(ctx, scope, request(args[2], liveKey, true))
		if err != nil {
			return err
		}
		return json.NewEncoder(os.Stdout).Encode(out)
	case "claim":
		hang, _ := strconv.Atoi(args[3])
		return drive(ctx, s, args[2], "fp-new", hang)
	case "recover":
		time.Sleep(limits.OwnerLease + 200*time.Millisecond)
		rep, err := s.Recover(ctx)
		if err != nil {
			return err
		}
		fmt.Printf("recovered %+v\n", *rep)
		return drive(ctx, s, "restarted", "fp-new", 0)
	case "perf":
		n, _ := strconv.Atoi(args[2])
		return perf(ctx, s, n)
	}
	return fmt.Errorf("unknown verb %q", args[0])
}

// drive claims the next job and runs it to ready. Each step is one
// committed transaction; "durable N" is printed only after the commit.
func drive(ctx context.Context, s *store.Store, owner, fp string, hang int) error {
	_, f, err := s.ClaimNext(ctx, owner)
	if errors.Is(err, store.ErrNotFound) {
		fmt.Println("nothing to claim")
		return nil
	}
	if err != nil {
		return err
	}
	steps := []func() error{
		func() error { return nil }, // the claim itself: queued -> building
		func() error { return s.Advance(ctx, f, store.Exporting) },
		func() error { return s.Advance(ctx, f, store.Importing) },
		func() error { return s.RecordCandidate(ctx, f, fp) },
		func() error { return s.Advance(ctx, f, store.Verifying) },
		func() error { _, err := s.Promote(ctx, f, verified(fp)); return err },
	}
	for i, step := range steps {
		if err := step(); err != nil {
			return fmt.Errorf("step %d: %w", i+1, err)
		}
		fmt.Printf("durable %d job=%s epoch=%d\n", i+1, f.JobID, f.Epoch)
		if hang == i+1 {
			select {} // the live script kills us here
		}
	}
	return nil
}

func perf(ctx context.Context, s *store.Store, n int) error {
	start := time.Now()
	for i := 0; i < n; i++ {
		k := key(fmt.Sprint("perf-", i))
		if _, err := s.Submit(ctx, scope, request(fmt.Sprint("perf-", i), k, false)); err != nil {
			return err
		}
		_, f, err := s.ClaimNext(ctx, "perf")
		if err != nil {
			return err
		}
		for _, st := range []store.State{store.Exporting, store.Importing} {
			if err := s.Advance(ctx, f, st); err != nil {
				return err
			}
		}
		if err := s.AppendLog(ctx, f, []string{"step 1", "step 2", "step 3"}); err != nil {
			return err
		}
		if err := s.RecordCandidate(ctx, f, fmt.Sprint("fp-", i)); err != nil {
			return err
		}
		if err := s.Advance(ctx, f, store.Verifying); err != nil {
			return err
		}
		if _, err := s.Promote(ctx, f, verified(fmt.Sprint("fp-", i))); err != nil {
			return err
		}
	}
	batch := time.Since(start)

	// Flood one job's log with 16x its cap.
	k := key("perf-log")
	if _, err := s.Submit(ctx, scope, request("perf-log", k, false)); err != nil {
		return err
	}
	_, f, err := s.ClaimNext(ctx, "perf")
	if err != nil {
		return err
	}
	line := make([]byte, 1000)
	for i := range line {
		line[i] = 'x'
	}
	logStart := time.Now()
	for written := int64(0); written < 16*limits.LogCapBytes; written += 10 * 1000 {
		batchLines := make([]string, 10)
		for i := range batchLines {
			batchLines[i] = string(line)
		}
		if err := s.AppendLog(ctx, f, batchLines); err != nil {
			return err
		}
	}
	fmt.Printf("batch builds=%d elapsed=%s per_build=%s log_flood=%s log_cap=%d\n",
		n, batch.Round(time.Millisecond), (batch / time.Duration(n)).Round(time.Microsecond),
		time.Since(logStart).Round(time.Millisecond), limits.LogCapBytes)
	return nil
}
