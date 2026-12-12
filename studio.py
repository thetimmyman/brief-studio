"""Run the optional private library on this computer."""

import os
import sys
import webbrowser
from pathlib import Path


def main():
    os.umask(0o077)
    os.environ.setdefault("DJANGO_SETTINGS_MODULE", "library.settings")
    from django.core.management import execute_from_command_line

    if len(sys.argv) < 2 or sys.argv[1] not in ("start", "open", "init"):
        return execute_from_command_line(sys.argv)
    import argparse

    import django

    django.setup()
    from django.conf import settings
    from django.contrib.auth import get_user_model
    from django.core.management import call_command
    from django.core.wsgi import get_wsgi_application
    from waitress import create_server

    from library.accounts import activation_page

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["start", "open", "init"])
    parser.add_argument("--port", type=int, default=8741)
    parser.add_argument("--no-browser", action="store_true")
    args = parser.parse_args()
    if not 1024 <= args.port <= 65535:
        parser.error("Use a port between 1024 and 65535.")
    url = f"http://127.0.0.1:{args.port}/"
    User = get_user_model()
    if args.action != "open":
        call_command("migrate", verbosity=0, interactive=False)
        if not User.objects.exists():
            User.objects.create_user("owner", is_staff=True)
        if args.action == "init":
            return
    owner = User.objects.get(is_staff=True)
    if args.action == "start":
        if not (settings.ROOT / "dist" / "Brief Studio.html").is_file():
            parser.error("Build the editor with python build.py first.")
        server = create_server(
            get_wsgi_application(),
            host="127.0.0.1",
            port=args.port,
            threads=4,
            max_request_body_size=540 * 1024**2,
            expose_tracebacks=False,
        )
        print(f"Brief Studio is running at {url}", flush=True)
    else:
        from urllib.request import urlopen

        with urlopen(url + "login/", timeout=3) as r:
            if r.headers.get("X-Brief-Studio") != settings.INSTANCE_ID:
                parser.error("No matching local library. Run studio.py start.")
    if not owner.has_usable_password():
        entry = settings.DATA / "Set up Brief Studio.html"
        import tempfile

        with tempfile.NamedTemporaryFile(dir=settings.DATA, delete=False) as f:
            f.write(activation_page(owner, url))
        Path(f.name).replace(entry)
        url = entry.as_uri()
        print(f"Choose your owner password by opening {entry}.", flush=True)
    if not args.no_browser:
        if not webbrowser.open(url):
            print(
                "Open the local address or the setup file shown above in your browser."
            )
    if args.action == "start":
        server.run()


if __name__ == "__main__":
    main()
