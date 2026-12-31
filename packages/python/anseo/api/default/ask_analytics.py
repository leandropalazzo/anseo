from http import HTTPStatus
from typing import Any

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.analytics_ask_request import AnalyticsAskRequest
from ...models.analytics_ask_response import AnalyticsAskResponse
from ...models.analytics_fair_use_error import AnalyticsFairUseError
from ...models.error import Error
from ...types import UNSET, Response, Unset


def _get_kwargs(
    *,
    body: AnalyticsAskRequest,
    x_anseo_project: str | Unset = UNSET,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}
    if not isinstance(x_anseo_project, Unset):
        headers["X-Anseo-Project"] = x_anseo_project

    _kwargs: dict[str, Any] = {
        "method": "post",
        "url": "/v1/analytics/ask",
    }

    _kwargs["json"] = body.to_dict()

    headers["Content-Type"] = "application/json"

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> AnalyticsAskResponse | AnalyticsFairUseError | Error | None:
    if response.status_code == 200:
        response_200 = AnalyticsAskResponse.from_dict(response.json())

        return response_200

    if response.status_code == 400:
        response_400 = Error.from_dict(response.json())

        return response_400

    if response.status_code == 401:
        response_401 = Error.from_dict(response.json())

        return response_401

    if response.status_code == 403:
        response_403 = Error.from_dict(response.json())

        return response_403

    if response.status_code == 404:
        response_404 = Error.from_dict(response.json())

        return response_404

    if response.status_code == 422:
        response_422 = Error.from_dict(response.json())

        return response_422

    if response.status_code == 429:
        response_429 = AnalyticsFairUseError.from_dict(response.json())

        return response_429

    if response.status_code == 500:
        response_500 = Error.from_dict(response.json())

        return response_500

    if response.status_code == 502:
        response_502 = Error.from_dict(response.json())

        return response_502

    if response.status_code == 503:
        response_503 = Error.from_dict(response.json())

        return response_503

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[AnalyticsAskResponse | AnalyticsFairUseError | Error]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    *,
    client: AuthenticatedClient | Client,
    body: AnalyticsAskRequest,
    x_anseo_project: str | Unset = UNSET,
) -> Response[AnalyticsAskResponse | AnalyticsFairUseError | Error]:
    """Ask the Citation Intelligence Analytics Agent. Zero Run Credits; no free-form SQL.

     Also served at `/api/v1/analytics/ask` with identical authentication and schemas.

    Args:
        x_anseo_project (str | Unset):
        body (AnalyticsAskRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[AnalyticsAskResponse | AnalyticsFairUseError | Error]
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
    body: AnalyticsAskRequest,
    x_anseo_project: str | Unset = UNSET,
) -> AnalyticsAskResponse | AnalyticsFairUseError | Error | None:
    """Ask the Citation Intelligence Analytics Agent. Zero Run Credits; no free-form SQL.

     Also served at `/api/v1/analytics/ask` with identical authentication and schemas.

    Args:
        x_anseo_project (str | Unset):
        body (AnalyticsAskRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        AnalyticsAskResponse | AnalyticsFairUseError | Error
    """

    return sync_detailed(
        client=client,
        body=body,
        x_anseo_project=x_anseo_project,
    ).parsed


async def asyncio_detailed(
    *,
    client: AuthenticatedClient | Client,
    body: AnalyticsAskRequest,
    x_anseo_project: str | Unset = UNSET,
) -> Response[AnalyticsAskResponse | AnalyticsFairUseError | Error]:
    """Ask the Citation Intelligence Analytics Agent. Zero Run Credits; no free-form SQL.

     Also served at `/api/v1/analytics/ask` with identical authentication and schemas.

    Args:
        x_anseo_project (str | Unset):
        body (AnalyticsAskRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[AnalyticsAskResponse | AnalyticsFairUseError | Error]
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
    body: AnalyticsAskRequest,
    x_anseo_project: str | Unset = UNSET,
) -> AnalyticsAskResponse | AnalyticsFairUseError | Error | None:
    """Ask the Citation Intelligence Analytics Agent. Zero Run Credits; no free-form SQL.

     Also served at `/api/v1/analytics/ask` with identical authentication and schemas.

    Args:
        x_anseo_project (str | Unset):
        body (AnalyticsAskRequest):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        AnalyticsAskResponse | AnalyticsFairUseError | Error
    """

    return (
        await asyncio_detailed(
            client=client,
            body=body,
            x_anseo_project=x_anseo_project,
        )
    ).parsed
