#!/bin/sh
# Installed independently of PR checkouts. Only inspect enrolled ning run paths.
exec sudo -n /usr/bin/python3.12 -I -B /opt/sandproof-pr-scope/native_observer.py --runs-root /data2/sandproof/runs "$@"
