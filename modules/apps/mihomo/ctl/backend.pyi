import sys

if sys.platform == "darwin":
    from launchd import Backend as Backend
else:
    from systemd import Backend as Backend
