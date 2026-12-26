import secrets
import sys
import time
import uuid


def uuid7():
    if sys.version_info >= (3, 14):
        return str(uuid.uuid7())
    b = bytearray((time.time_ns() // 1_000_000).to_bytes(6, "big") + secrets.token_bytes(10))
    b[6] = (b[6] & 0x0F) | 0x70
    b[8] = (b[8] & 0x3F) | 0x80
    return str(uuid.UUID(bytes=bytes(b)))
