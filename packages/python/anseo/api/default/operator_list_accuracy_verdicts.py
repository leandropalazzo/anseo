from http import HTTPStatus
from typing import Any
from urllib.parse import quote
from uuid import UUID

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.accuracy_verdict_list import AccuracyVerdictList
from ...models.error import Error
from ...types import Response


def _get_kwargs(
    brand_id: UUID,
) -> dict[str, Any]:

    _kwargs: dict[str, Any] = {
        "method": "get",
        "url": "/v1/operator/brands/{brand_id}/accuracy".format(
            brand_id=quote(str(brand_id), safe=""),
        ),
    }

    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> AccuracyVerdictList | Error | None:
    if response.status_code == 200:
        response_200 = AccuracyVerdictList.from_dict(response.json())

        return response_200

    if response.status_code == 401:
        response_401 = Error.from_dict(response.json())

        return response_401

    if response.status_code == 403:
        response_403 = Error.from_dict(response.json())

        return response_403

    if response.status_code == 404:
        response_404 = Error.from_dict(response.json())

        return response_404

    if response.status_code == 500:
        response_500 = Error.from_dict(response.json())

        return response_500

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[AccuracyVerdictList | Error]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    brand_id: UUID,
    *,
    client: AuthenticatedClient | Client,
) -> Response[AccuracyVerdictList | Error]:
    """Story 34.3 — the brand-accuracy verdict list for the admin console. Same body as the tenant
    endpoint, but operator-scoped: gated by the global ANSEO_OPERATOR_API_KEY (X-Anseo-API-Key) and not
    restricted to one brand; tenant project keys are rejected with 403. Read-only.

    Args:
        brand_id (UUID):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[AccuracyVerdictList | Error]
    """

    kwargs = _get_kwargs(
        brand_id=brand_id,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    brand_id: UUID,
    *,
    client: AuthenticatedClient | Client,
) -> AccuracyVerdictList | Error | None:
    """Story 34.3 — the brand-accuracy verdict list for the admin console. Same body as the tenant
    endpoint, but operator-scoped: gated by the global ANSEO_OPERATOR_API_KEY (X-Anseo-API-Key) and not
    restricted to one brand; tenant project keys are rejected with 403. Read-only.

    Args:
        brand_id (UUID):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        AccuracyVerdictList | Error
    """

    return sync_detailed(
        brand_id=brand_id,
        client=client,
    ).parsed


async def asyncio_detailed(
    brand_id: UUID,
    *,
    client: AuthenticatedClient | Client,
) -> Response[AccuracyVerdictList | Error]:
    """Story 34.3 — the brand-accuracy verdict list for the admin console. Same body as the tenant
    endpoint, but operator-scoped: gated by the global ANSEO_OPERATOR_API_KEY (X-Anseo-API-Key) and not
    restricted to one brand; tenant project keys are rejected with 403. Read-only.

    Args:
        brand_id (UUID):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[AccuracyVerdictList | Error]
    """

    kwargs = _get_kwargs(
        brand_id=brand_id,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    brand_id: UUID,
    *,
    client: AuthenticatedClient | Client,
) -> AccuracyVerdictList | Error | None:
    """Story 34.3 — the brand-accuracy verdict list for the admin console. Same body as the tenant
    endpoint, but operator-scoped: gated by the global ANSEO_OPERATOR_API_KEY (X-Anseo-API-Key) and not
    restricted to one brand; tenant project keys are rejected with 403. Read-only.

    Args:
        brand_id (UUID):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        AccuracyVerdictList | Error
    """

    return (
        await asyncio_detailed(
            brand_id=brand_id,
            client=client,
        )
    ).parsed
