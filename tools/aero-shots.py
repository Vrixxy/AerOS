#!/usr/bin/env python3
"""Takes a screenshot of the VM of live-aero.ps1 every so often:
aero-shots.py <folder> <seconds> [interval]."""
import os
import socket
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from ppm2png import convert

folder, seconds = sys.argv[1], float(sys.argv[2])
interval = float(sys.argv[3]) if len(sys.argv) > 3 else 1.0
os.makedirs(folder, exist_ok=True)
start = time.time()
monitor = None
while time.time() - start < seconds:
    try:
        monitor = monitor or socket.create_connection(("127.0.0.1", 45512), 1)
        ppm = os.path.join(folder, "shot.ppm").replace("\\", "/")
        if os.path.exists(ppm):
            os.remove(ppm)
        monitor.sendall(f'screendump "{ppm}"\n'.encode())
        time.sleep(0.35)
        convert(ppm, os.path.join(folder, f"{time.time() - start:06.1f}.png"))
    except OSError:
        monitor = None
    time.sleep(interval)
