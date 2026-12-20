"""Synthetic Core Audio bridge checks; these never open a process tap or request access."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


@unittest.skipUnless(sys.platform == "darwin", "Core Audio is macOS-only")
class ApplicationAudioTests(unittest.TestCase):
    def test_ring_conversion_and_packaged_availability(self):
        root = Path(__file__).resolve().parents[2]
        with tempfile.TemporaryDirectory(prefix="acheflow audio test ") as temporary:
            directory = Path(temporary)
            binary = directory / "audio-test"
            subprocess.run([
                "xcrun", "clang", "-O1", "-g", "-fsanitize=address,undefined",
                "-fobjc-arc", "-fblocks", "-Werror", "-mmacosx-version-min=11.0",
                "-framework", "AppKit", "-framework", "AVFoundation",
                "-framework", "CoreAudio", "-framework", "AudioToolbox",
                str(root / "crates/acheflow-camera/native/application_audio_test.m"),
                "-o", str(binary),
            ], check=True, capture_output=True)
            subprocess.run([str(binary)], check=True, capture_output=True)
            app = directory / "Audio fixture.app"
            subprocess.run([
                sys.executable, str(root / "native/macos/build-dev-app.py"),
                "--output", str(app), "--binary", str(binary),
            ], check=True, capture_output=True)
            result = subprocess.run([
                str(app / "Contents/MacOS/acheflow"), "--packaged-support",
            ], check=True, capture_output=True, text=True)
            self.assertIn("no taps opened", result.stdout)
