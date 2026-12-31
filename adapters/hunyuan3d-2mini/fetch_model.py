#!/usr/bin/env python3
"""Last install step: checks that PyTorch can use the GPU, then downloads the model files.

Downloads exactly the files listed here (the full model repository is about 25 GB) from fixed
versions, resumes after an interruption, and checks every file's SHA-256. Files that are already
there and correct are kept.
"""
import hashlib
import json
import os
import ssl
import sys
import time
import urllib.error
import urllib.request

HF = "https://huggingface.co/tencent/Hunyuan3D-2mini/resolve/f90a0f7df7d5e6f71109cf333f6a95a0ae3194a6/"
# (path in the model folder, URL, size in bytes, SHA-256)
FILES = [
    ("config.yaml", HF + "hunyuan3d-dit-v2-mini/config.yaml", 1628, "cabcba7f6115752c8fe5b370e12bf714936f70377a8a80f151872f76c2d64609"),
    (
        "model.fp16.safetensors",
        HF + "hunyuan3d-dit-v2-mini/model.fp16.safetensors",
        3819958234,
        "3cc66f3bea33e4062b7dbc875ffe1d70c4888914aec3e91b60f94e9bd01b522b",
    ),
    # Background removal (Apache-2.0), from the rembg project.
    (
        os.path.join("u2net", "u2net.onnx"),
        "https://github.com/danielgatis/rembg/releases/download/v0.0.0/u2net.onnx",
        175997641,
        "8d10d2f3bb75ae3b6d527c77944fc5e7dcd94b29809d47a739a7a728a912b491",
    ),
]
ATTEMPTS = 8
CHUNK = 1 << 20


class InstallError(Exception):
    pass


def emit(**msg):
    print(json.dumps(msg), flush=True)


def check_gpu():
    import torch

    if torch.version.cuda is None:
        raise InstallError("The installed PyTorch is the CPU-only version, which this model can't use.")
    if not torch.cuda.is_available():
        raise InstallError("PyTorch can't use the graphics card. Update the NVIDIA driver, restart the PC, then install again.")
    torch.ones(8, device="cuda").sum().item()  # also proves this PyTorch still supports the card
    emit(type="log", msg=f"PyTorch {torch.__version__} works on {torch.cuda.get_device_name()}")


def ssl_context():
    context = ssl.create_default_context()
    try:
        import certifi

        context.load_verify_locations(certifi.where())
    except ImportError:
        pass
    return context


def mb(size):
    return size // 1_000_000


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        while chunk := f.read(CHUNK):
            digest.update(chunk)
    return digest.hexdigest()


def fetch(path, url, size, expected, wait=2.0):
    """Downloads `url` to `path`, continuing `<path>.part` if there is one."""
    name = os.path.basename(path)
    if os.path.isfile(path) and os.path.getsize(path) == size:
        emit(type="stage", name=f"Checking {name}")
        if sha256(path) == expected:
            return
    os.makedirs(os.path.dirname(path), exist_ok=True)
    part = path + ".part"
    emit(type="stage", name=f"Downloading {name}", total=max(1, mb(size)))
    failures = 0
    while (done := os.path.getsize(part) if os.path.exists(part) else 0) < size:
        try:
            request = urllib.request.Request(url, headers={"Range": f"bytes={done}-"} if done else {})
            with urllib.request.urlopen(request, timeout=60, context=ssl_context()) as response:
                resumed = response.status == 206
                with open(part, "ab" if resumed else "wb") as f:
                    done = done if resumed else 0
                    while chunk := response.read(CHUNK):
                        f.write(chunk)
                        done += len(chunk)
                        failures = 0
                        emit(type="progress", step=mb(done), message=f"{name}: {mb(done)} of {mb(size)} MB")
            if done < size:
                raise OSError("the connection closed early")
        except (OSError, urllib.error.URLError) as e:
            failures += 1
            if failures == ATTEMPTS:
                raise InstallError(f"Couldn't download {name}: {e}. Check the internet connection and install again; it continues where it stopped.")
            emit(type="log", level="warn", msg=f"Download of {name} interrupted ({e}); trying again")
            time.sleep(min(30.0, wait * failures))
    emit(type="stage", name=f"Checking {name}")
    actual = sha256(part)
    if os.path.getsize(part) != size or actual != expected:
        os.remove(part)
        raise InstallError(f"{name} was damaged on the way (SHA-256 {actual}). Install again to download it afresh.")
    os.replace(part, path)


def main():
    try:
        check_gpu()
        for path, url, size, expected in FILES:
            fetch(os.path.join(os.environ["MESHBRIDGE_MODEL_DIR"], path), url, size, expected)
    except InstallError as e:
        emit(type="error", msg=str(e))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
