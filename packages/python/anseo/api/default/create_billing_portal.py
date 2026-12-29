from http import HTTPStatus
from typing import Any, cast

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.create_billing_portal_body import CreateBillingPortalBody
from ...models.create_billing_portal_response_200 import CreateBillingPortalResponse200
from ...models.error import Error
from ...types import UNSET, Response, Unset


def _get_kwargs(
    *,
    body: CreateBillingPortalBody | Unset = UNSET,
    x_anseo_project: str | Unset = UNSET,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}
    if not isinstance(x_anseo_project, Unset):
        headers["X-Anseo-Project"] = x_anseo_project

    _kwargs: dict[str, Any] = {
        "method": "post",
        "url": "/v1/billing/portal",
    }

    if not isinstance(body, Unset):
        _kwargs["json"] = body.to_dict()

    headers["Content-Type"] = "application/json"

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Any | CreateBillingPortalResponse200 | Error | None:
    if response.status_code == 200:
        response_200 = CreateBillingPortalResponse200.from_dict(response.json())

        return response_200

    if response.status_code == 401:
        response_401 = Error.from_dict(response.json())

        return response_401

    if response.status_code == 403:
        response_403 = cast(Any, None)
        return response_403

    if response.status_code == 409:
        response_409 = cast(Any, None)
        return response_409

    if response.status_code == 503:
        response_503 = cast(Any, None)
        return response_503

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[Any | CreateBillingPortalResponse200 | Error]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    *,
    client: AuthenticatedClient | Client,
    body: CreateBillingPortalBody | Unset = UNSET,
    x_anseo_project: str | Unset = UNSET,
) -> Response[Any | CreateBillingPortalResponse200 | Error]:
    """Story 60.2 — Creates a Stripe Billing Portal session for the authenticated org. The return URL is
    taken from BILLING_PORTAL_RETURN_URL config.

    Args:
        x_anseo_project (str | Unset):
        body (CreateBillingPortalBody | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any | CreateBillingPortalResponse200 | Error]
    """

    kwargs = _get_kwargs(
        body=body,
        x_anseo_project=x_anseo_project,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    *,
    client: AuthenticatedClient | Client,
    body: CreateBillingPortalBody | Unset = UNSET,
    x_anseo_project: str | Unset = UNSET,
) -> Any | CreateBillingPortalResponse200 | Error | None:
    """Story 60.2 — Creates a Stripe Billing Portal session for the authenticated org. The return URL is
    taken from BILLING_PORTAL_RETURN_URL config.

    Args:
        x_anseo_project (str | Unset):
        body (CreateBillingPortalBody | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Any | CreateBillingPortalResponse200 | Error
    """

    return sync_detailed(
        client=client,
        body=body,
        x_anseo_project=x_anseo_project,
    ).parsed


async def asyncio_detailed(
    *,
    client: AuthenticatedClient | Client,
    body: CreateBillingPortalBody | Unset = UNSET,
    x_anseo_project: str | Unset = UNSET,
) -> Response[Any | CreateBillingPortalResponse200 | Error]:
    """Story 60.2 — Creates a Stripe Billing Portal session for the authenticated org. The return URL is
    taken from BILLING_PORTAL_RETURN_URL config.

    Args:
        x_anseo_project (str | Unset):
        body (CreateBillingPortalBody | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any | CreateBillingPortalResponse200 | Error]
    """

    kwargs = _get_kwargs(
        body=body,
        x_anseo_project=x_anseo_project,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    *,
    client: AuthenticatedClient | Client,
    body: CreateBillingPortalBody | Unset = UNSET,
    x_anseo_project: str | Unset = UNSET,
) -> Any | CreateBillingPortalResponse200 | Error | None:
    """Story 60.2 — Creates a Stripe Billing Portal session for the authenticated org. The return URL is
    taken from BILLING_PORTAL_RETURN_URL config.

    Args:
        x_anseo_project (str | Unset):
        body (CreateBillingPortalBody | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Any | CreateBillingPortalResponse200 | Error
    """

    return (
        await asyncio_detailed(
            client=client,
            body=body,
            x_anseo_project=x_anseo_project,
        )
    ).parsed
