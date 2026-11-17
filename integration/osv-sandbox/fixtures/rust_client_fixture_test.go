package sandbox

// Explicit cross-language broker fixture. It runs the real HTTP/Unix/store
// boundary with a named execution fixture; it never starts a VMM or LO.
import (
	"crypto/tls"
	"crypto/x509"
	"encoding/json"
	"io"
	"log/slog"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"
	"time"
)

func TestRustDocumentClientFixture(t *testing.T) {
	root := os.Getenv("LOMCP_RUST_CLIENT_FIXTURE")
	if root == "" {
		t.Skip("cross-language fixture is explicitly started by its parent")
	}
	certRoot := os.Getenv("LOMCP_RUST_CLIENT_CERTIFICATES")
	runner := &documentTestRunner{output: []byte("%PDF-cross-language-fixture\x00\xff\n")}
	_, client := newDocumentTestBroker(t, runner)
	api := NewAPIWithDocuments(runner, NewSingleTokenAuthenticator("doc-token"), slog.New(slog.NewTextHandler(io.Discard, nil)), &client)
	identity, err := tls.LoadX509KeyPair(filepath.Join(certRoot, "server.pem"), filepath.Join(certRoot, "server-key.pem"))
	if err != nil {
		t.Fatal(err)
	}
	ca, err := os.ReadFile(filepath.Join(certRoot, "ca.pem"))
	if err != nil {
		t.Fatal(err)
	}
	roots := x509.NewCertPool()
	if !roots.AppendCertsFromPEM(ca) {
		t.Fatal("fixture CA")
	}
	server := httptest.NewUnstartedServer(api)
	server.TLS = &tls.Config{MinVersion: tls.VersionTLS13, MaxVersion: tls.VersionTLS13, Certificates: []tls.Certificate{identity}, ClientCAs: roots, ClientAuth: tls.RequireAndVerifyClientCert}
	server.StartTLS()
	defer server.Close()
	info, _ := json.Marshal(map[string]string{"endpoint": server.URL, "scope": "component-fixture; no VMM or LO"})
	if err := os.WriteFile(filepath.Join(root, "ready.json"), info, 0600); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(90 * time.Second)
	for time.Now().Before(deadline) {
		if _, err := os.Stat(filepath.Join(root, "stop")); err == nil {
			if runner.calls.Load() != 1 {
				t.Fatalf("expected one idempotent execution, got %d", runner.calls.Load())
			}
			return
		}
		time.Sleep(20 * time.Millisecond)
	}
	t.Fatal("parent did not stop broker fixture")
}
