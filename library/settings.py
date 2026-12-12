"""Private runtime state belongs to the current OS user, outside the source tree."""

import os
import secrets
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DATA = (
    Path(
        os.getenv(
            "BRIEF_STUDIO_HOME", Path.home() / ".local" / "share" / "brief-studio"
        )
    )
    .expanduser()
    .resolve()
)
if DATA.is_relative_to(ROOT):
    raise RuntimeError("Choose a private data folder outside the source tree.")
DATA.mkdir(mode=0o700, parents=True, exist_ok=True)
if os.name == "posix" and (
    DATA.stat().st_uid != os.getuid() or DATA.stat().st_mode & 0o077
):
    raise RuntimeError("The library directory must be private to this OS account.")


def local_random(name):
    path = DATA / name
    try:
        with path.open("x", encoding="ascii") as f:
            f.write(secrets.token_urlsafe(48))
    except FileExistsError:
        pass
    value = path.read_text(encoding="ascii")
    if len(value) < 48:
        raise RuntimeError("Missing local application settings.")
    return value


SECRET_KEY = local_random("signing.key")
INSTANCE_ID = local_random("instance.txt")
DEBUG = False
ALLOWED_HOSTS = ["127.0.0.1"]
ROOT_URLCONF = "library.urls"
INSTALLED_APPS = [
    "django.contrib.auth",
    "django.contrib.contenttypes",
    "django.contrib.sessions",
    "django.contrib.messages",
    "library",
]
MIDDLEWARE = [
    "django.middleware.security.SecurityMiddleware",
    "library.middleware.PrivateResponse",
    "django.contrib.sessions.middleware.SessionMiddleware",
    "django.middleware.common.CommonMiddleware",
    "django.middleware.csrf.CsrfViewMiddleware",
    "django.contrib.auth.middleware.AuthenticationMiddleware",
    "django.contrib.messages.middleware.MessageMiddleware",
    "django.middleware.clickjacking.XFrameOptionsMiddleware",
]
DATABASES = {
    "default": {
        "ENGINE": "django.db.backends.sqlite3",
        "NAME": DATA / "library.sqlite3",
        "OPTIONS": {"timeout": 15},
    }
}
DEFAULT_AUTO_FIELD = "django.db.models.BigAutoField"
TEMPLATES = [
    {
        "BACKEND": "django.template.backends.django.DjangoTemplates",
        "APP_DIRS": True,
        "OPTIONS": {
            "context_processors": [
                "django.template.context_processors.request",
                "django.contrib.auth.context_processors.auth",
                "django.contrib.messages.context_processors.messages",
            ]
        },
    }
]
USE_TZ = True
TIME_ZONE = "UTC"
FILE_UPLOAD_TEMP_DIR = str(DATA)
FILE_UPLOAD_MAX_MEMORY_SIZE = 1024 * 1024
DATA_UPLOAD_MAX_MEMORY_SIZE = 96 * 1024**2
SESSION_COOKIE_NAME = "brief_" + INSTANCE_ID[:12]
SESSION_COOKIE_SAMESITE = "Strict"
SESSION_COOKIE_AGE = 12 * 3600
SESSION_EXPIRE_AT_BROWSER_CLOSE = True
CSRF_USE_SESSIONS = True
SECURE_REFERRER_POLICY = "same-origin"
LOGIN_URL = "/login/"
LOGIN_REDIRECT_URL = "/"
LOGOUT_REDIRECT_URL = "/login/"
PASSWORD_RESET_TIMEOUT = 3600
AUTH_PASSWORD_VALIDATORS = [
    {"NAME": "django.contrib.auth.password_validation." + name}
    for name in (
        "UserAttributeSimilarityValidator",
        "MinimumLengthValidator",
        "CommonPasswordValidator",
        "NumericPasswordValidator",
    )
]
