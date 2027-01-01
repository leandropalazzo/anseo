from http import HTTPStatus
from typing import Any

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.workos_webhook_body import WorkosWebhookBody
from ...types import Response


def _get_kwargs(
    *,
    body: WorkosWebhookBody,
    work_os_signature: str,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}
    headers["WorkOS-Signature"] = work_os_signature

    _kwargs: dict[str, Any] = {
        "method": "post",
        "url": "/v1/webhooks/workos",
    }

    _kwargs["json"] = body.to_dict()

    headers["Content-Type"] = "application/json"

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Any | None:
    if response.status_code == 200:
        return None

    if response.status_code == 400:
        return None

    if response.status_code == 401:
        return None

    if response.status_code == 409:
        return None

    if response.status_code == 500:
        return None

    if response.status_code == 502:
        return None

    if response.status_code == 503:
        return None

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[Any]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    *,
    client: AuthenticatedClient | Client,
    body: WorkosWebhookBody,
    work_os_signature: str,
) -> Response[Any]:
    """Story 66.3 — WorkOS webhook receiver. Authenticated by the WorkOS-Signature HMAC-SHA256 header; no
    API key required. Idempotent: a duplicate delivery is acknowledged and does nothing.

    Args:
        work_os_signature (str):
        body (WorkosWebhookBody):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any]
    """

    kwargs = _get_kwargs(
        body=body,
        work_os_signature=work_os_signature,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


async def asyncio_detailed(
    *,
    client: AuthenticatedClient | Client,
    body: WorkosWebhookBody,
    work_os_signature: str,
) -> Response[Any]:
    """Story 66.3 — WorkOS webhook receiver. Authenticated by the WorkOS-Signature HMAC-SHA256 header; no
    API key required. Idempotent: a duplicate delivery is acknowledged and does nothing.

    Args:
        work_os_signature (str):
        body (WorkosWebhookBody):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any]
    """

    kwargs = _get_kwargs(
        body=body,
        work_os_signature=work_os_signature,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)
