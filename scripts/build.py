#!/usr/bin/env python3
"""Delegate standalone container builds to the pinned Base owner."""
from pathlib import Path
import subprocess
import sys

product = Path(__file__).resolve().parents[1]
base = product.parent / 'services-base'
subprocess.run([sys.executable, str(base / 'scripts/build_product.py'),
                '--root', str(product), *sys.argv[1:]], check=True)
