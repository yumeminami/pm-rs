"""Serve fixed public WebSocket test messages over one numeric loopback socket."""

import base64
import hashlib
import json
import socket
import struct
import sys


def read_frame(stream):
    first, second = stream.read(2)
    assert first == 0x81 and second & 0x80
    size = second & 0x7f
    if size == 126:
        size = struct.unpack("!H", stream.read(2))[0]
    mask = stream.read(4)
    return json.loads(bytes(byte ^ mask[i % 4] for i, byte in enumerate(stream.read(size))))


def send_text(connection, value):
    data = json.dumps(value).encode()
    length = bytes([len(data)]) if len(data) < 126 else b"\x7e" + struct.pack("!H", len(data))
    connection.sendall(b"\x81" + length + data)


with socket.socket() as listener:
    listener.bind(("127.0.0.1", 0))
    listener.listen(1)
    listener.settimeout(6)
    print(listener.getsockname()[1], flush=True)
    request = json.loads(sys.stdin.readline())
    with listener.accept()[0] as connection, connection.makefile("rb") as stream:
        connection.settimeout(6)
        assert stream.readline().startswith(b"GET ")
        headers = {}
        while (line := stream.readline().strip()):
            key, value = line.split(b":", 1)
            headers[key.lower()] = value.strip()
        accept = base64.b64encode(hashlib.sha1(
            headers[b"sec-websocket-key"] + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        ).digest())
        connection.sendall(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
            b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept + b"\r\n\r\n"
        )
        for expected in request["subscriptions"]:
            assert read_frame(stream) == expected
        for frame in request["frames"]:
            send_text(connection, frame)
        # Keep the generation alive until the test releases the feed.
        while connection.recv(1024):
            pass
