"""Real bounded-pipe forwarding, full duplex backpressure and half-close."""
import os
from pathlib import Path
import socket
import subprocess
import sys
import threading
import unittest


@unittest.skipUnless(os.name == 'posix', 'QEMU connector requires Unix inherited descriptors')
class QemuS3ConnectorTests(unittest.TestCase):
    def child(self, connection, idle=2):
        script = Path(__file__).resolve().parents[1] / 'scripts'
        env = {**os.environ, 'PYTHONPATH': str(script)}
        code = 'import socket,sys; from qemu_s3_connector import bridge; bridge(socket.socket(fileno=int(sys.argv[1])),float(sys.argv[2]))'
        return subprocess.Popen([sys.executable, '-c', code, str(connection.fileno()), str(idle)],
                                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                pass_fds=[connection.fileno()], env=env)

    def test_large_full_duplex_transfer_and_remote_half_close_preserve_every_byte(self):
        upload = bytes(range(256)) * 8192
        download = bytes(reversed(range(256))) * 8192
        guest, remote = socket.socketpair()
        received = bytearray()
        failures = []
        process = self.child(guest)
        guest.close()
        def send():
            try:
                remote.sendall(download)
                remote.shutdown(socket.SHUT_WR)
            except BaseException as error:
                failures.append(error)
        def receive():
            try:
                while data := remote.recv(65536):
                    received.extend(data)
            except BaseException as error:
                failures.append(error)
        sending = threading.Thread(target=send, daemon=True)
        receiving = threading.Thread(target=receive, daemon=True)
        sending.start(); receiving.start()
        try:
            output, error = process.communicate(upload, timeout=10)
            sending.join(2); receiving.join(2)
            self.assertFalse(sending.is_alive() or receiving.is_alive())
            self.assertEqual(failures, [])
            self.assertEqual(process.returncode, 0, error.decode())
            self.assertEqual(output, download)
            self.assertEqual(received, upload)
            self.assertEqual(error, b'')
        finally:
            remote.close()
            if process.poll() is None:
                process.kill(); process.wait()

    def test_idle_connection_has_a_deadline(self):
        guest, remote = socket.socketpair()
        process = self.child(guest, idle=0.02)
        guest.close()
        try:
            process.wait(timeout=3)
            output, _ = process.communicate()
            self.assertNotEqual(process.returncode, 0)
            self.assertEqual(output, b'')
        finally:
            remote.close()
            if process.poll() is None:
                process.kill(); process.wait()


if __name__ == '__main__':
    unittest.main()
