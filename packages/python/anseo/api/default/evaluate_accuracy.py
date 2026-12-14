from http import HTTPStatus
from typing import Any
from urllib.parse import quote
from uuid import UUID

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.error import Error
from ...models.upgrade_required import UpgradeRequired
from ...types import UNSET, Response, Unset


def _get_kwargs(
    brand_id: UUID,
    *,
    x_anseo_project: str | Unset = UNSET,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}
    if not isinstance(x_anseo_project, Unset):
        headers["X-Anseo-Project"] = x_anseo_project

    _kwargs: dict[str, Any] = {
        "method": "post",
        "url": "/v1/brands/{brand_id}/accuracy/evaluate".format(
            brand_id=quote(str(brand_id), safe=""),
        ),
    }

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Error | UpgradeRequired | None:
    if response.status_code == 401:
        response_401 = Error.from_dict(response.json())

        return response_401

    if response.status_code == 402:
        response_402 = UpgradeRequired.from_dict(response.json())

        return response_402

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[Error | UpgradeRequired]:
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
    x_anseo_project: str | Unset = UNSET,
) -> Response[Error | UpgradeRequired]:
    """Story 34.4 — entitlement gate for brand-accuracy evaluation. The open-source build has no evaluator
    and answers 402 so clients get an explicit upgrade prompt instead of a 404.

    Args:
        brand_id (UUID):
        x_anseo_project (str | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Error | UpgradeRequired]
    """

    kwargs = _get_kwargs(
        brand_id=brand_id,
        x_anseo_project=x_anseo_project,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    brand_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    x_anseo_project: str | Unset = UNSET,
) -> Error | UpgradeRequired | None:
    """Story 34.4 — entitlement gate for brand-accuracy evaluation. The open-source build has no evaluator
    and answers 402 so clients get an explicit upgrade prompt instead of a 404.

    Args:
        brand_id (UUID):
        x_anseo_project (str | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Error | UpgradeRequired
    """

    return sync_detailed(
        brand_id=brand_id,
        client=client,
        x_anseo_project=x_anseo_project,
    ).parsed


async def asyncio_detailed(
    brand_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    x_anseo_project: str | Unset = UNSET,
) -> Response[Error | UpgradeRequired]:
    """Story 34.4 — entitlement gate for brand-accuracy evaluation. The open-source build has no evaluator
    and answers 402 so clients get an explicit upgrade prompt instead of a 404.

    Args:
        brand_id (UUID):
        x_anseo_project (str | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Error | UpgradeRequired]
    """

    kwargs = _get_kwargs(
        brand_id=brand_id,
        x_anseo_project=x_anseo_project,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    brand_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    x_anseo_project: str | Unset = UNSET,
) -> Error | UpgradeRequired | None:
    """Story 34.4 — entitlement gate for brand-accuracy evaluation. The open-source build has no evaluator
    and answers 402 so clients get an explicit upgrade prompt instead of a 404.

    Args:
        brand_id (UUID):
        x_anseo_project (str | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Error | UpgradeRequired
    """

    return (
        await asyncio_detailed(
            brand_id=brand_id,
            client=client,
            x_anseo_project=x_anseo_project,
        )
    ).parsed
