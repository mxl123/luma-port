"""Obtain the pinned upstream firmware at build time. No board access."""
import argparse
import hashlib
from pathlib import Path
import sys
from tempfile import NamedTemporaryFile
from urllib.request import Request, urlopen

NAME = "tapveo-xiao-esp32s3-v0.4.1.bin"
URL = "https://github.com/tapveo/core/releases/download/v0.4.1/" + NAME
SIZE = 1_569_520
SHA256 = "e47f1e6d70207537fd312b21a0d06bb24deeddd0d8498f45fdd8902bb41258f9"
OUT = Path(__file__).resolve().parents[1] / "firmware" / NAME


def checked(stream):
    data = stream.read(SIZE + 1)
    if len(data) != SIZE or hashlib.sha256(data).hexdigest() != SHA256:
        raise ValueError("Unexpected firmware size or SHA-256. No files were changed.")
    return data


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--from-file", type=Path, help="use a local release image, without downloading")
    args = parser.parse_args()
    if OUT.exists():
        with OUT.open("rb") as file:
            checked(file)
    else:
        if args.from_file:
            with args.from_file.open("rb") as file:
                data = checked(file)
        else:
            print("Downloading", URL)
            with urlopen(Request(URL, headers={"User-Agent": "LumaPort-build"}), timeout=45) as response:
                data = checked(response)
        OUT.parent.mkdir(exist_ok=True, parents=True)
        with NamedTemporaryFile(dir=OUT.parent, delete=False) as file:
            tmp = Path(file.name)
            file.write(data)
        try:
            tmp.replace(OUT)
        finally:
            tmp.unlink(missing_ok=True)
    print("Verified", NAME, SHA256)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError) as error:
        print(f"Firmware preparation failed: {error}", file=sys.stderr)
        sys.exit(1)
