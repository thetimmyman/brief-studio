import html

from django import forms
from django.conf import settings
from django.contrib import messages
from django.contrib.auth import get_user_model, login
from django.contrib.auth.decorators import login_required
from django.contrib.auth.forms import SetPasswordForm
from django.contrib.auth.tokens import default_token_generator
from django.core.exceptions import PermissionDenied
from django.db import IntegrityError, transaction
from django.http import Http404, HttpResponse
from django.shortcuts import get_object_or_404, redirect, render
from django.views.decorators.http import require_POST

User = get_user_model()


def activation_page(user, url):
    """This private file contains a single-use link. The fragment stays out of the request URL."""
    secret = default_token_generator.make_token(user)
    target = html.escape(f"{url}activate/{user.pk}/#{secret}", quote=True)
    return (
        f'<!doctype html><html lang="en"><meta charset="utf-8"><title>Open Brief Studio</title>'
        f'<meta name="referrer" content="no-referrer"><meta http-equiv="refresh" content="0;url={target}">'
        f'<a href="{target}">Choose a password for Brief Studio</a></html>'
    ).encode()


def activate(request, pk):
    if request.user.is_authenticated:
        return redirect("home")
    user = get_object_or_404(User, pk=pk, is_active=True)
    if user.has_usable_password():
        return redirect("login")
    form = SetPasswordForm(user, request.POST or None)
    if request.method == "POST":
        token = request.POST.get("code", "")
        if not default_token_generator.check_token(user, token):
            return render(request, "expired.html", status=400)
        if form.is_valid():
            # Only the first successful use can replace the unusable password.
            previous = user.password
            form.save(commit=False)
            if not User.objects.filter(pk=pk, password=previous, is_active=True).update(
                password=user.password
            ):
                return redirect("login")
            login(request, user)
            if user.is_staff:
                (settings.DATA / "Set up Brief Studio.html").unlink(missing_ok=True)
            return redirect("home")
    return render(
        request,
        "auth.html",
        {
            "form": form,
            "activation": True,
            "account": user.username,
            "code": request.POST.get("code", ""),
        },
    )


class AddMember(forms.Form):
    username = forms.RegexField(
        r"^[A-Za-z0-9][A-Za-z0-9._-]{0,39}$",
        max_length=40,
        error_messages={
            "invalid": "Use letters, numbers, periods, dashes or underscores."
        },
    )


@login_required
def accounts(request):
    if not request.user.is_staff:
        raise PermissionDenied
    form = AddMember(request.POST or None)
    if request.method == "POST" and form.is_valid():
        name = form.cleaned_data["username"]
        try:
            with transaction.atomic():
                if User.objects.filter(username__iexact=name).exists():
                    raise IntegrityError
                User.objects.create_user(name)
        except IntegrityError:
            form.add_error("username", "That name is taken.")
        else:
            messages.success(
                request,
                "Account created. Download its private setup file to choose a password.",
            )
            return redirect("accounts")
    return render(
        request,
        "accounts.html",
        {
            "form": form,
            "members": User.objects.filter(is_staff=False).order_by("username"),
        },
    )


@login_required
@require_POST
def member(request, pk, action):
    if not request.user.is_staff:
        raise PermissionDenied
    person = get_object_or_404(User, pk=pk, is_staff=False)
    if action == "toggle":
        person.is_active = not person.is_active
        if not person.has_usable_password():
            person.set_unusable_password()
        person.save()
        # Invalidate previous sessions even if access is later re-enabled.
        from django.contrib.sessions.models import Session

        for session in Session.objects.all():
            if session.get_decoded().get("_auth_user_id") == str(pk):
                session.delete()
        return redirect("accounts")
    if action == "setup" and person.is_active and not person.has_usable_password():
        return HttpResponse(
            activation_page(person, request.build_absolute_uri("/")),
            headers={
                "Content-Disposition": 'attachment; filename="Set up Brief Studio.html"'
            },
        )
    raise Http404
