// The isolated E2E appliance has no network interface. Seed its local login
// and serve the test release over loopback in the same format as GitHub.
package main

import (
	"context"
	"log"
	"net/http"
	"os"
	"time"

	"github.com/moyn-dev/sandcastle-incus/internal/authapp"
)

func main() {
	ctx := context.Background()
	db, err := authapp.OpenDatabase("/var/lib/sandcastle/auth/auth.db")
	check(err)
	check(authapp.Migrate(ctx, db))
	check(authapp.BootstrapAdmins(ctx, db, []string{"operator"}))
	token, err := authapp.CreateCLIToken(ctx, db, "operator", time.Now())
	check(err)
	check(db.Close())
	check(os.WriteFile("/run/operator-token", []byte(token), 0600))
	const base = "/moyn-dev/sandcastle-incus/releases/"
	http.Handle(base+"latest", http.RedirectHandler(base+"tag/v1.1.0", 302))
	http.HandleFunc(base+"tag/v1.1.0", func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(200) })
	http.Handle(base+"download/v1.1.0/", http.StripPrefix(base+"download/v1.1.0/", http.FileServer(http.Dir("/release"))))
	log.Fatal(http.ListenAndServe("127.0.0.1:9880", nil))
}

func check(err error) {
	if err != nil {
		log.Fatal(err)
	}
}
