package sandbox

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
	"time"
)

// This fixture is compiled with the locked sandbox package, then run only in
// an isolated, root-owned KVM validation directory on the acceptance host.
func TestLOMCPDocumentChannelOnKVM(t *testing.T) {
	configPath := os.Getenv("LOMCP_DOCUMENT_KVM_CONFIG")
	if configPath == "" {
		t.Skip("set LOMCP_DOCUMENT_KVM_CONFIG to an isolated validation fixture")
	}
	if os.Geteuid() != 0 || !strings.Contains(configPath, "/osv-offline-validation-lomcp-") {
		t.Fatal("document KVM fixture requires root and its own validation directory")
	}
	config, err := LoadConfig(configPath)
	if err != nil {
		t.Fatal(err)
	}
	if config.Backend != "firecracker-linux" || config.Jailer == nil || config.LinuxGuest == nil ||
		!strings.HasPrefix(config.Jailer.ParentCgroup, "lomcp-acceptance-") {
		t.Fatal("document KVM fixture requires the isolated jailed Linux backend")
	}
	artifacts, err := ResolveArtifacts(config.ArtifactRoot, config.Kernel, config.Image)
	if err != nil {
		t.Fatal(err)
	}
	backend := FirecrackerLinuxBackend{
		Path: config.HypervisorPath, Jailer: config.Jailer,
		Guest: *config.LinuxGuest, OutputLimit: config.Limits.MaxOutputByte,
	}
	root := filepath.Dir(configPath)
	id, err := randomID()
	if err != nil {
		t.Fatal(err)
	}
	workdir, err := os.MkdirTemp(root, "job-"+id+"-")
	if err != nil {
		t.Fatal(err)
	}
	instanceID := filepath.Base(workdir)
	artifactDir := filepath.Join(workdir, "artifacts")
	if err := os.Mkdir(artifactDir, 0o700); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	defer cancel()
	var command *exec.Cmd
	var done chan error
	t.Cleanup(func() {
		cancel()
		if done != nil && command != nil {
			_ = command.Process.Kill()
			select {
			case <-done:
			case <-time.After(5 * time.Second):
				t.Error("VMM did not exit after kill")
			}
		}
		if err := cleanupCgroupWithDeadline(config.Jailer.ParentCgroup, instanceID, 3*time.Second); err != nil {
			t.Errorf("cleanup document cgroup: %v", err)
		}
		if err := os.RemoveAll(workdir); err != nil {
			t.Errorf("cleanup document workdir: %v", err)
		}
	})
	jobID, err := randomID()
	if err != nil {
		t.Fatal(err)
	}
	const expected = "lomcp-kvm-document-channel\n"
	inputPath := filepath.Join(workdir, "shared-template.bin")
	if err := os.WriteFile(inputPath, []byte(expected), 0o444); err != nil {
		t.Fatal(err)
	}
	inputSHA := fmt.Sprintf("%x", sha256.Sum256([]byte(expected)))
	request := RunRequest{
		Entrypoint: "/bin/sh", Args: []string{"-c", "cat /input/shared-template.bin > /workspace/result.bin"},
		MemoryMiB: 256, VCPUs: 1, TimeoutMS: 30_000, Network: "none", jobID: jobID,
		document: &documentExecution{
			inputs:      []documentInput{{DocumentFile: DocumentFile{Path: "shared-template.bin", Size: int64(len(expected)), SHA256: inputSHA}, hostPath: inputPath}},
			outputs:     []DocumentOutputSpec{{Path: "result.bin", MaxBytes: 1024}},
			artifactDir: artifactDir,
		},
	}
	command, err = backend.Command(ctx, request, artifacts, workdir)
	if err != nil {
		t.Fatal(err)
	}
	if err := prepareJobCgroup(*config.Jailer, instanceID, workdir); err != nil {
		t.Fatal(err)
	}
	var output limitedBuffer
	output.limit = 32 << 10
	command.Dir = workdir
	command.Env = []string{"PATH=/usr/sbin:/usr/bin:/sbin:/bin", "LANG=C", "LC_ALL=C"}
	command.SysProcAttr = &syscall.SysProcAttr{Setpgid: true, Pdeathsig: syscall.SIGKILL}
	command.Stdout, command.Stderr = &output, &output
	if err := command.Start(); err != nil {
		t.Fatalf("start jailed VM: %v", err)
	}
	done = make(chan error, 1)
	go func() { done <- command.Wait() }()
	cgroupPath := filepath.Join("/sys/fs/cgroup", config.Jailer.ParentCgroup, instanceID)
	go moveKVMPITThread(ctx.Done(), command.Process.Pid, cgroupPath)
	result, err := backend.Exchange(ctx, request, workdir)
	if err != nil {
		t.Fatalf("document guest exchange: %v; VMM=%s", err, output.String())
	}
	payload, protocolOK, guestOK := extractGuestResultFor(result, jobID, linuxResultPrefix, documentGuestProtocol)
	if !protocolOK || !guestOK {
		t.Fatalf("document result invalid: protocol=%t guest=%t payload=%s", protocolOK, guestOK, payload)
	}
	var fields map[string]any
	if err := json.Unmarshal(payload, &fields); err != nil {
		t.Fatal(err)
	}
	artifact, err := os.ReadFile(filepath.Join(artifactDir, "output_0000.bin"))
	if err != nil {
		t.Fatal(err)
	}
	if string(artifact) != expected {
		t.Fatalf("wrong artifact contents: %q", artifact)
	}
	original, err := os.ReadFile(inputPath)
	if err != nil || string(original) != expected {
		t.Fatalf("shared input changed: %v", err)
	}
	t.Logf("KVM document artifact verified: bytes=%d sha256=%x instance=%s", len(artifact), sha256.Sum256(artifact), instanceID)
	cancel()
	select {
	case err := <-done:
		if err != nil {
			t.Logf("VMM exited after document completion: %v", err)
		}
		done = nil
	case <-time.After(5 * time.Second):
		t.Fatal(fmt.Errorf("VMM did not exit after document completion; output=%s", output.String()))
	}
}
