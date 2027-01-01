from http import HTTPStatus
from typing import Any, cast

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.error import Error
from ...models.operator_org_credits_page import OperatorOrgCreditsPage
from ...types import UNSET, Response, Unset


def _get_kwargs(
    *,
    limit: int | Unset = 50,
    cursor: str | Unset = UNSET,
    x_anseo_operator_actor: str,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}
    headers["X-Anseo-Operator-Actor"] = x_anseo_operator_actor

    params: dict[str, Any] = {}

    params["limit"] = limit

    params["cursor"] = cursor

    params = {k: v for k, v in params.items() if v is not UNSET and v is not None}

    _kwargs: dict[str, Any] = {
        "method": "get",
        "url": "/v1/operator/credits/orgs",
        "params": params,
    }

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Any | Error | OperatorOrgCreditsPage | None:
    if response.status_code == 200:
        response_200 = OperatorOrgCreditsPage.from_dict(response.json())

        return response_200

    if response.status_code == 400:
        response_400 = Error.from_dict(response.json())

        return response_400

    if response.status_code == 401:
        response_401 = cast(Any, None)
        return response_401

    if response.status_code == 403:
        response_403 = cast(Any, None)
        return response_403

    if response.status_code == 500:
        response_500 = Error.from_dict(response.json())

        return response_500

    if response.status_code == 503:
        response_503 = cast(Any, None)
        return response_503

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[Any | Error | OperatorOrgCreditsPage]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    *,
    client: AuthenticatedClient | Client,
    limit: int | Unset = 50,
    cursor: str | Unset = UNSET,
    x_anseo_operator_actor: str,
) -> Response[Any | Error | OperatorOrgCreditsPage]:
    """Run Credit balances of all organizations, newest organization first. Each organization returned gets
    an audit event.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        limit (int | Unset):  Default: 50.
        cursor (str | Unset):
        x_anseo_operator_actor (str):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any | Error | OperatorOrgCreditsPage]
    """

    kwargs = _get_kwargs(
        limit=limit,
        cursor=cursor,
        x_anseo_operator_actor=x_anseo_operator_actor,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    *,
    client: AuthenticatedClient | Client,
    limit: int | Unset = 50,
    cursor: str | Unset = UNSET,
    x_anseo_operator_actor: str,
) -> Any | Error | OperatorOrgCreditsPage | None:
    """Run Credit balances of all organizations, newest organization first. Each organization returned gets
    an audit event.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        limit (int | Unset):  Default: 50.
        cursor (str | Unset):
        x_anseo_operator_actor (str):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Any | Error | OperatorOrgCreditsPage
    """

    return sync_detailed(
        client=client,
        limit=limit,
        cursor=cursor,
        x_anseo_operator_actor=x_anseo_operator_actor,
    ).parsed


async def asyncio_detailed(
    *,
    client: AuthenticatedClient | Client,
    limit: int | Unset = 50,
    cursor: str | Unset = UNSET,
    x_anseo_operator_actor: str,
) -> Response[Any | Error | OperatorOrgCreditsPage]:
    """Run Credit balances of all organizations, newest organization first. Each organization returned gets
    an audit event.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        limit (int | Unset):  Default: 50.
        cursor (str | Unset):
        x_anseo_operator_actor (str):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[Any | Error | OperatorOrgCreditsPage]
    """

    kwargs = _get_kwargs(
        limit=limit,
        cursor=cursor,
        x_anseo_operator_actor=x_anseo_operator_actor,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    *,
    client: AuthenticatedClient | Client,
    limit: int | Unset = 50,
    cursor: str | Unset = UNSET,
    x_anseo_operator_actor: str,
) -> Any | Error | OperatorOrgCreditsPage | None:
    """Run Credit balances of all organizations, newest organization first. Each organization returned gets
    an audit event.

     Needs the operator key (ANSEO_OPERATOR_API_KEY) in X-Anseo-API-Key. The 401 for a missing key and
    the 403 for any other key have an empty body. On a hosted deployment a bearer token sent together
    with the key is a 400 `mixed_credentials`, with `detail` instead of `message`.

    Args:
        limit (int | Unset):  Default: 50.
        cursor (str | Unset):
        x_anseo_operator_actor (str):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Any | Error | OperatorOrgCreditsPage
    """

    return (
        await asyncio_detailed(
            client=client,
            limit=limit,
            cursor=cursor,
            x_anseo_operator_actor=x_anseo_operator_actor,
        )
    ).parsed
