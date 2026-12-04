// Command kitchen-mock answers as GitHub, an Anthropic model provider and a brain, for the
// Kitchen's end-to-end test. It is not part of the sandcastle release.
package main

import (
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"flag"
	"fmt"
	"log"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"

	"github.com/moyn-dev/sandcastle-incus/internal/e2e/kitchenmock"
)

func main() {
	listen := flag.String("listen", ":8443", "address to listen on; TLS and plain HTTP share it")
	seedFile := flag.String("seed", "", "seed file (JSON); empty uses the built-in seed")
	dataDir := flag.String("data", "", "directory for repositories and certificates (default: a new temporary directory)")
	hosts := flag.String("hosts", "localhost,127.0.0.1", "comma-separated hostnames and IPs the certificate names")
	noTLS := flag.Bool("no-tls", false, "serve plain HTTP only")
	webhookCA := flag.String("webhook-ca", "", "PEM file of extra CAs to trust when sending webhooks")
	printSeed := flag.Bool("print-seed", false, "print the built-in seed and exit")
	flag.Parse()

	if *printSeed {
		enc := json.NewEncoder(os.Stdout)
		enc.SetIndent("", "  ")
		_ = enc.Encode(kitchenmock.DefaultSeed())
		return
	}
	seed, err := kitchenmock.LoadSeed(*seedFile)
	if err != nil {
		log.Fatal(err)
	}
	if *dataDir == "" {
		if *dataDir, err = os.MkdirTemp("", "kitchen-mock-"); err != nil {
			log.Fatal(err)
		}
	}
	client := http.DefaultClient
	if *webhookCA != "" {
		pool, err := x509.SystemCertPool()
		if err != nil {
			pool = x509.NewCertPool()
		}
		pemData, err := os.ReadFile(*webhookCA)
		if err != nil || !pool.AppendCertsFromPEM(pemData) {
			log.Fatalf("webhook CA %s: no certificates (%v)", *webhookCA, err)
		}
		client = &http.Client{Transport: &http.Transport{TLSClientConfig: &tls.Config{RootCAs: pool}}}
	}
	mock, err := kitchenmock.New(kitchenmock.Config{Seed: seed, DataDir: *dataDir, WebhookClient: client})
	if err != nil {
		log.Fatal(err)
	}

	ln, err := net.Listen("tcp", *listen)
	if err != nil {
		log.Fatal(err)
	}
	if !*noTLS {
		cert, ca, err := kitchenmock.Certificates(filepath.Join(*dataDir, "tls"), strings.Split(*hosts, ","))
		if err != nil {
			log.Fatal(err)
		}
		mock.SetCA(ca)
		ln = kitchenmock.DualListener(ln, &tls.Config{Certificates: []tls.Certificate{cert}, NextProtos: []string{"http/1.1"}})
		fmt.Printf("kitchen-mock: CA %s\n", filepath.Join(*dataDir, "tls", "ca.pem"))
	}
	fmt.Printf("kitchen-mock: listening on %s (data %s)\n", ln.Addr(), *dataDir)
	log.Fatal(http.Serve(ln, mock))
}
