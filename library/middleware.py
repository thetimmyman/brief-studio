from django.conf import settings
from django.utils.cache import add_never_cache_headers


class PrivateResponse:
    def __init__(self, get_response):
        self.get_response = get_response

    def __call__(self, request):
        request.get_host()
        response = self.get_response(request)
        if request.method == "HEAD" and response.streaming:
            # A WSGI file wrapper can otherwise send the attachment after a HEAD request.
            response.streaming_content = ()
        add_never_cache_headers(response)
        response["X-Brief-Studio"] = settings.INSTANCE_ID
        response["Cross-Origin-Resource-Policy"] = "same-origin"
        if "Content-Security-Policy" in response:
            return response
        response["Content-Security-Policy"] = (
            "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data: blob:; "
            "media-src 'self' data: blob:; connect-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'"
        )
        return response
