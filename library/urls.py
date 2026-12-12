from django.contrib.auth import views as auth
from django.http import HttpResponse
from django.urls import path

from . import (
    accounts,
    branding,
    editor,
    narration,
    productions,
    scenes,
    uploads,
    views,
    writer,
)

urlpatterns = [
    path("favicon.ico", lambda request: HttpResponse(status=204)),
    path("", views.home, name="home"),
    path("watch/<uuid:pk>/", views.watch, name="watch"),
    path("narrate/", narration.narrate, name="narrate"),
    path("writer/<str:stage>/", writer.write, name="writer"),
    path("studio/", editor.editor, name="editor"),
    path("brand/", branding.brand, name="brand"),
    path("produce/", productions.save, name="produce"),
    path("assemble/<uuid:pk>/", productions.assemble, name="assemble"),
    path("deliver/<uuid:pk>/<str:part>/", productions.download, name="deliver"),
    path("revisions/", editor.revisions, name="revisions"),
    path("revision/<uuid:pk>/", editor.revision, name="revision"),
    path("scenes/<uuid:pk>/", scenes.scenes, name="scenes"),
    path("script/<uuid:pk>/", editor.script, name="script"),
    path("source/<uuid:pk>/", editor.source, name="source"),
    path("assets/<str:name>", views.asset, name="asset"),
    path("add/", uploads.add, name="add"),
    path("add/<uuid:pk>/", uploads.add, name="add-cut"),
    path("notes/<uuid:pk>/", views.summary, name="summary"),
    path("movie/<uuid:pk>/", views.movie, name="movie"),
    path("poster/<uuid:pk>/", views.poster, name="poster"),
    path("file/<uuid:pk>/", views.attachment, name="file"),
    path("login/", auth.LoginView.as_view(template_name="auth.html"), name="login"),
    path("logout/", auth.LogoutView.as_view(), name="logout"),
    path(
        "password/",
        auth.PasswordChangeView.as_view(template_name="auth.html", success_url="/"),
        name="password",
    ),
    path("activate/<int:pk>/", accounts.activate, name="activate"),
    path("accounts/", accounts.accounts, name="accounts"),
    path("accounts/<int:pk>/<str:action>/", accounts.member, name="member"),
]
