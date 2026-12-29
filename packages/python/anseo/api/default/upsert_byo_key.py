from http import HTTPStatus
from typing import Any
from urllib.parse import quote
from uuid import UUID

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.error import Error
from ...models.upsert_byo_key_body import UpsertBYOKeyBody
from ...models.upsert_byo_key_response_200 import UpsertBYOKeyResponse200
from ...models.upsert_byo_key_response_201 import UpsertBYOKeyResponse201
from ...types import Response


def _get_kwargs(
    project_id: UUID,
    *,
    body: UpsertBYOKeyBody,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}

    _kwargs: dict[str, Any] = {
        "method": "post",
        "url": "/v1/projects/{project_id}/providers/byo-key".format(
            project_id=quote(str(project_id), safe=""),
        ),
    }

    _kwargs["json"] = body.to_dict()

    headers["Content-Type"] = "application/json"

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Error | UpsertBYOKeyResponse200 | UpsertBYOKeyResponse201 | None:
    if response.status_code == 200:
        response_200 = UpsertBYOKeyResponse200.from_dict(response.json())

        return response_200

    if response.status_code == 201:
        response_201 = UpsertBYOKeyResponse201.from_dict(response.json())

        return response_201

    if response.status_code == 401:
        response_401 = Error.from_dict(response.json())

        return response_401

    if response.status_code == 403:
        response_403 = Error.from_dict(response.json())

        return response_403

    if response.status_code == 503:
        response_503 = Error.from_dict(response.json())

        return response_503

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[Error | UpsertBYOKeyResponse200 | UpsertBYOKeyResponse201]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    project_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: UpsertBYOKeyBody,
) -> Response[Error | UpsertBYOKeyResponse200 | UpsertBYOKeyResponse201]:
    """Story 60.3 — Create or rotate a BYO provider API key for a project. Returns 201 on create, 200 on
    rotate. Requires Agency or Enterprise plan. Fails 503 if ANSEO_PROVIDER_KEY_MASTER_KEY is not
    configured.

    Args:
        project_id (UUID):
        body (UpsertBYOKeyBody):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Error | UpsertBYOKeyResponse200 | UpsertBYOKeyResponse201]
    """

    kwargs = _get_kwargs(
        project_id=project_id,
        body=body,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    project_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: UpsertBYOKeyBody,
) -> Error | UpsertBYOKeyResponse200 | UpsertBYOKeyResponse201 | None:
    """Story 60.3 — Create or rotate a BYO provider API key for a project. Returns 201 on create, 200 on
    rotate. Requires Agency or Enterprise plan. Fails 503 if ANSEO_PROVIDER_KEY_MASTER_KEY is not
    configured.

    Args:
        project_id (UUID):
        body (UpsertBYOKeyBody):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Error | UpsertBYOKeyResponse200 | UpsertBYOKeyResponse201
    """

    return sync_detailed(
        project_id=project_id,
        client=client,
        body=body,
    ).parsed


async def asyncio_detailed(
    project_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: UpsertBYOKeyBody,
) -> Response[Error | UpsertBYOKeyResponse200 | UpsertBYOKeyResponse201]:
    """Story 60.3 — Create or rotate a BYO provider API key for a project. Returns 201 on create, 200 on
    rotate. Requires Agency or Enterprise plan. Fails 503 if ANSEO_PROVIDER_KEY_MASTER_KEY is not
    configured.

    Args:
        project_id (UUID):
        body (UpsertBYOKeyBody):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Error | UpsertBYOKeyResponse200 | UpsertBYOKeyResponse201]
    """

    kwargs = _get_kwargs(
        project_id=project_id,
        body=body,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    project_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    body: UpsertBYOKeyBody,
) -> Error | UpsertBYOKeyResponse200 | UpsertBYOKeyResponse201 | None:
    """Story 60.3 — Create or rotate a BYO provider API key for a project. Returns 201 on create, 200 on
    rotate. Requires Agency or Enterprise plan. Fails 503 if ANSEO_PROVIDER_KEY_MASTER_KEY is not
    configured.

    Args:
        project_id (UUID):
        body (UpsertBYOKeyBody):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Error | UpsertBYOKeyResponse200 | UpsertBYOKeyResponse201
    """

    return (
        await asyncio_detailed(
            project_id=project_id,
            client=client,
            body=body,
        )
    ).parsed
