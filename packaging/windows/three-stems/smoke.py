"""Run the bundled Windows CPU separator from inside a freshly extracted ZIP."""
import array
import math
import pathlib
import struct
import subprocess
import sys
import tempfile
import wave

SR = 44100
N = SR * 8

def test(bundle: pathlib.Path):
    with tempfile.TemporaryDirectory(prefix="FilmCraft offline smoke ") as folder:
        p = pathlib.Path(folder)
        fixture = p / "Mixed soundtrack.wav"
        # Three distinguishable test components: gated harmonics, sustained tones,
        # and short alternating transients. This is a wiring check, not a quality rating.
        samples = array.array("h")
        for i in range(N):
            t = i / SR
            dialogue = 0.2 * max(0, math.sin(2 * math.pi * 2.1 * t))
            dialogue *= sum(math.sin(2 * math.pi * f * t) for f in (176, 352, 704, 1408)) / 4
            music = 0.12 * math.sin(2 * math.pi * (220 if t < 4 else 261.63) * t)
            transient = 0.4 * math.exp(-55 * (t % 1.25)) * math.sin(2 * math.pi * 81 * t)
            samples.extend((round(32767 * (dialogue + music + transient)),
                            round(32767 * (dialogue + music - transient * 0.4))))
        with wave.open(str(fixture), "wb") as out:
            out.setparams((2, 2, SR, 0, "NONE", "not compressed"))
            out.writeframes(samples.tobytes())
        output = p / "Separated audio"
        subprocess.run([str(bundle / "node.exe"), str(bundle / "mrx-sidecar.mjs"),
                        str(fixture), str(output), "2"], check=True, timeout=180)
        paths = sorted(output.glob("*.wav"))
        assert [x.name for x in paths] == ["dialogue.wav", "effects.wav", "music.wav"]
        hashes = set()
        import hashlib
        for path in paths:
            data = path.read_bytes()
            assert len(data) == 44 + N * 8, path
            assert data[:4] == b"RIFF" and data[8:16] == b"WAVEfmt ", path
            assert struct.unpack_from("<HHI", data, 20) == (3, 2, SR), path
            assert struct.unpack_from("<I", data, 40)[0] == N * 8, path
            floats = array.array("f")
            floats.frombytes(data[44:])
            assert all(math.isfinite(x) for x in floats), path
            assert sum(x * x for x in floats) / len(floats) > 1e-9, path
            hashes.add(hashlib.sha256(data[44:]).hexdigest())
        assert len(hashes) == 3, "outputs must be three distinct estimates"
        print(f"Offline Windows CPU: 3 distinct stereo WAV stems, {N} frames each")

if __name__ == "__main__":
    test(pathlib.Path(sys.argv[1]).resolve(strict=True))
