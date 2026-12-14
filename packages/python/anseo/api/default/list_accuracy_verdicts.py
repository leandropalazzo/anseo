from http import HTTPStatus
from typing import Any
from urllib.parse import quote
from uuid import UUID

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.accuracy_verdict_list import AccuracyVerdictList
from ...models.error import Error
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
        "method": "get",
        "url": "/v1/brands/{brand_id}/accuracy".format(
            brand_id=quote(str(brand_id), safe=""),
        ),
    }

    _kwargs["headers"] = headers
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
    x_anseo_project: str | Unset = UNSET,
) -> Response[AccuracyVerdictList | Error]:
    """Story 34.2 — stored brand-accuracy verdicts for a brand, newest first (at most 500). Available on
    every plan; it only reads existing rows and never triggers an evaluation, so an empty list is a
    normal answer. The brand must be the one the API key is scoped to.

    Args:
        brand_id (UUID):
        x_anseo_project (str | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[AccuracyVerdictList | Error]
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
) -> AccuracyVerdictList | Error | None:
    """Story 34.2 — stored brand-accuracy verdicts for a brand, newest first (at most 500). Available on
    every plan; it only reads existing rows and never triggers an evaluation, so an empty list is a
    normal answer. The brand must be the one the API key is scoped to.

    Args:
        brand_id (UUID):
        x_anseo_project (str | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        AccuracyVerdictList | Error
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
) -> Response[AccuracyVerdictList | Error]:
    """Story 34.2 — stored brand-accuracy verdicts for a brand, newest first (at most 500). Available on
    every plan; it only reads existing rows and never triggers an evaluation, so an empty list is a
    normal answer. The brand must be the one the API key is scoped to.

    Args:
        brand_id (UUID):
        x_anseo_project (str | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[AccuracyVerdictList | Error]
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
) -> AccuracyVerdictList | Error | None:
    """Story 34.2 — stored brand-accuracy verdicts for a brand, newest first (at most 500). Available on
    every plan; it only reads existing rows and never triggers an evaluation, so an empty list is a
    normal answer. The brand must be the one the API key is scoped to.

    Args:
        brand_id (UUID):
        x_anseo_project (str | Unset):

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
            x_anseo_project=x_anseo_project,
        )
    ).parsed
