from http import HTTPStatus
from typing import Any, cast
from urllib.parse import quote
from uuid import UUID

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.delete_byo_key_scope import DeleteBYOKeyScope
from ...models.error import Error
from ...types import UNSET, Response, Unset


def _get_kwargs(
    project_id: UUID,
    *,
    provider: str,
    scope: DeleteBYOKeyScope | Unset = DeleteBYOKeyScope.PROJECT,
) -> dict[str, Any]:

    params: dict[str, Any] = {}

    params["provider"] = provider

    json_scope: str | Unset = UNSET
    if not isinstance(scope, Unset):
        json_scope = scope.value

    params["scope"] = json_scope

    params = {k: v for k, v in params.items() if v is not UNSET and v is not None}

    _kwargs: dict[str, Any] = {
        "method": "delete",
        "url": "/v1/projects/{project_id}/providers/byo-key".format(
            project_id=quote(str(project_id), safe=""),
        ),
        "params": params,
    }

    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Any | Error | None:
    if response.status_code == 204:
        response_204 = cast(Any, None)
        return response_204

    if response.status_code == 401:
        response_401 = Error.from_dict(response.json())

        return response_401

    if response.status_code == 403:
        response_403 = Error.from_dict(response.json())

        return response_403

    if response.status_code == 404:
        response_404 = Error.from_dict(response.json())

        return response_404

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[Any | Error]:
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
    provider: str,
    scope: DeleteBYOKeyScope | Unset = DeleteBYOKeyScope.PROJECT,
) -> Response[Any | Error]:
    """Story 60.3 — Hard-delete a BYO provider API key for a project. Allowed on every plan, so a
    downgraded organization can remove its stored keys. Returns 204 on success, 404 when no key exists
    for the given provider.

    Args:
        project_id (UUID):
        provider (str): Provider name (openai, anthropic, gemini, perplexity, grok, mistral,
            openrouter)
        scope (DeleteBYOKeyScope | Unset): Key scope to delete: 'project' (default) or
            'organization' (org-wide key; requires ORG_UPDATE) Default: DeleteBYOKeyScope.PROJECT.

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any | Error]
    """

    kwargs = _get_kwargs(
        project_id=project_id,
        provider=provider,
        scope=scope,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    project_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    provider: str,
    scope: DeleteBYOKeyScope | Unset = DeleteBYOKeyScope.PROJECT,
) -> Any | Error | None:
    """Story 60.3 — Hard-delete a BYO provider API key for a project. Allowed on every plan, so a
    downgraded organization can remove its stored keys. Returns 204 on success, 404 when no key exists
    for the given provider.

    Args:
        project_id (UUID):
        provider (str): Provider name (openai, anthropic, gemini, perplexity, grok, mistral,
            openrouter)
        scope (DeleteBYOKeyScope | Unset): Key scope to delete: 'project' (default) or
            'organization' (org-wide key; requires ORG_UPDATE) Default: DeleteBYOKeyScope.PROJECT.

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Any | Error
    """

    return sync_detailed(
        project_id=project_id,
        client=client,
        provider=provider,
        scope=scope,
    ).parsed


async def asyncio_detailed(
    project_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    provider: str,
    scope: DeleteBYOKeyScope | Unset = DeleteBYOKeyScope.PROJECT,
) -> Response[Any | Error]:
    """Story 60.3 — Hard-delete a BYO provider API key for a project. Allowed on every plan, so a
    downgraded organization can remove its stored keys. Returns 204 on success, 404 when no key exists
    for the given provider.

    Args:
        project_id (UUID):
        provider (str): Provider name (openai, anthropic, gemini, perplexity, grok, mistral,
            openrouter)
        scope (DeleteBYOKeyScope | Unset): Key scope to delete: 'project' (default) or
            'organization' (org-wide key; requires ORG_UPDATE) Default: DeleteBYOKeyScope.PROJECT.

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any | Error]
    """

    kwargs = _get_kwargs(
        project_id=project_id,
        provider=provider,
        scope=scope,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    project_id: UUID,
    *,
    client: AuthenticatedClient | Client,
    provider: str,
    scope: DeleteBYOKeyScope | Unset = DeleteBYOKeyScope.PROJECT,
) -> Any | Error | None:
    """Story 60.3 — Hard-delete a BYO provider API key for a project. Allowed on every plan, so a
    downgraded organization can remove its stored keys. Returns 204 on success, 404 when no key exists
    for the given provider.

    Args:
        project_id (UUID):
        provider (str): Provider name (openai, anthropic, gemini, perplexity, grok, mistral,
            openrouter)
        scope (DeleteBYOKeyScope | Unset): Key scope to delete: 'project' (default) or
            'organization' (org-wide key; requires ORG_UPDATE) Default: DeleteBYOKeyScope.PROJECT.

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Any | Error
    """

    return (
        await asyncio_detailed(
            project_id=project_id,
            client=client,
            provider=provider,
            scope=scope,
        )
    ).parsed
