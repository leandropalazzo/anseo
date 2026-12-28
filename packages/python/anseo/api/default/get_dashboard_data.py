import datetime
from http import HTTPStatus
from typing import Any
from urllib.parse import quote
from uuid import UUID

import httpx

from ... import errors
from ...client import AuthenticatedClient, Client
from ...models.dashboard_data import DashboardData
from ...models.error import Error
from ...models.get_dashboard_data_compare import GetDashboardDataCompare
from ...types import UNSET, Response, Unset


def _get_kwargs(
    id: UUID,
    *,
    window_days: int | Unset = UNSET,
    end_date: datetime.date | Unset = UNSET,
    providers: str | Unset = UNSET,
    domain: str | Unset = UNSET,
    compare: GetDashboardDataCompare | Unset = UNSET,
    override: bool | Unset = UNSET,
    x_anseo_project: str | Unset = UNSET,
) -> dict[str, Any]:
    headers: dict[str, Any] = {}
    if not isinstance(x_anseo_project, Unset):
        headers["X-Anseo-Project"] = x_anseo_project

    params: dict[str, Any] = {}

    params["window_days"] = window_days

    json_end_date: str | Unset = UNSET
    if not isinstance(end_date, Unset):
        json_end_date = end_date.isoformat()
    params["end_date"] = json_end_date

    params["providers"] = providers

    params["domain"] = domain

    json_compare: str | Unset = UNSET
    if not isinstance(compare, Unset):
        json_compare = compare.value

    params["compare"] = json_compare

    params["override"] = override

    params = {k: v for k, v in params.items() if v is not UNSET and v is not None}

    _kwargs: dict[str, Any] = {
        "method": "get",
        "url": "/v1/dashboards/{id}/data".format(
            id=quote(str(id), safe=""),
        ),
        "params": params,
    }

    _kwargs["headers"] = headers
    return _kwargs


def _parse_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> DashboardData | Error | None:
    if response.status_code == 200:
        response_200 = DashboardData.from_dict(response.json())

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

    if response.status_code == 500:
        response_500 = Error.from_dict(response.json())

        return response_500

    if response.status_code == 503:
        response_503 = Error.from_dict(response.json())

        return response_503

    if client.raise_on_unexpected_status:
        raise errors.UnexpectedStatus(response.status_code, response.content)
    else:
        return None


def _build_response(
    *, client: AuthenticatedClient | Client, response: httpx.Response
) -> Response[DashboardData | Error]:
    return Response(
        status_code=HTTPStatus(response.status_code),
        content=response.content,
        headers=response.headers,
        parsed=_parse_response(client=client, response=response),
    )


def sync_detailed(
    id: UUID,
    *,
    client: AuthenticatedClient | Client,
    window_days: int | Unset = UNSET,
    end_date: datetime.date | Unset = UNSET,
    providers: str | Unset = UNSET,
    domain: str | Unset = UNSET,
    compare: GetDashboardDataCompare | Unset = UNSET,
    override: bool | Unset = UNSET,
    x_anseo_project: str | Unset = UNSET,
) -> Response[DashboardData | Error]:
    """Run every widget through the guarded recipe executor.

     Also served at `/api/v1/dashboards/{id}/data` with identical authentication and schemas.

    Args:
        id (UUID):
        window_days (int | Unset):
        end_date (datetime.date | Unset):
        providers (str | Unset):
        domain (str | Unset):
        compare (GetDashboardDataCompare | Unset):
        override (bool | Unset):
        x_anseo_project (str | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[DashboardData | Error]
    """

    kwargs = _get_kwargs(
        id=id,
        window_days=window_days,
        end_date=end_date,
        providers=providers,
        domain=domain,
        compare=compare,
        override=override,
        x_anseo_project=x_anseo_project,
    )

    response = client.get_httpx_client().request(
        **kwargs,
    )

    return _build_response(client=client, response=response)


def sync(
    id: UUID,
    *,
    client: AuthenticatedClient | Client,
    window_days: int | Unset = UNSET,
    end_date: datetime.date | Unset = UNSET,
    providers: str | Unset = UNSET,
    domain: str | Unset = UNSET,
    compare: GetDashboardDataCompare | Unset = UNSET,
    override: bool | Unset = UNSET,
    x_anseo_project: str | Unset = UNSET,
) -> DashboardData | Error | None:
    """Run every widget through the guarded recipe executor.

     Also served at `/api/v1/dashboards/{id}/data` with identical authentication and schemas.

    Args:
        id (UUID):
        window_days (int | Unset):
        end_date (datetime.date | Unset):
        providers (str | Unset):
        domain (str | Unset):
        compare (GetDashboardDataCompare | Unset):
        override (bool | Unset):
        x_anseo_project (str | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        DashboardData | Error
    """

    return sync_detailed(
        id=id,
        client=client,
        window_days=window_days,
        end_date=end_date,
        providers=providers,
        domain=domain,
        compare=compare,
        override=override,
        x_anseo_project=x_anseo_project,
    ).parsed


async def asyncio_detailed(
    id: UUID,
    *,
    client: AuthenticatedClient | Client,
    window_days: int | Unset = UNSET,
    end_date: datetime.date | Unset = UNSET,
    providers: str | Unset = UNSET,
    domain: str | Unset = UNSET,
    compare: GetDashboardDataCompare | Unset = UNSET,
    override: bool | Unset = UNSET,
    x_anseo_project: str | Unset = UNSET,
) -> Response[DashboardData | Error]:
    """Run every widget through the guarded recipe executor.

     Also served at `/api/v1/dashboards/{id}/data` with identical authentication and schemas.

    Args:
        id (UUID):
        window_days (int | Unset):
        end_date (datetime.date | Unset):
        providers (str | Unset):
        domain (str | Unset):
        compare (GetDashboardDataCompare | Unset):
        override (bool | Unset):
        x_anseo_project (str | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        Response[DashboardData | Error]
    """

    kwargs = _get_kwargs(
        id=id,
        window_days=window_days,
        end_date=end_date,
        providers=providers,
        domain=domain,
        compare=compare,
        override=override,
        x_anseo_project=x_anseo_project,
    )

    response = await client.get_async_httpx_client().request(**kwargs)

    return _build_response(client=client, response=response)


async def asyncio(
    id: UUID,
    *,
    client: AuthenticatedClient | Client,
    window_days: int | Unset = UNSET,
    end_date: datetime.date | Unset = UNSET,
    providers: str | Unset = UNSET,
    domain: str | Unset = UNSET,
    compare: GetDashboardDataCompare | Unset = UNSET,
    override: bool | Unset = UNSET,
    x_anseo_project: str | Unset = UNSET,
) -> DashboardData | Error | None:
    """Run every widget through the guarded recipe executor.

     Also served at `/api/v1/dashboards/{id}/data` with identical authentication and schemas.

    Args:
        id (UUID):
        window_days (int | Unset):
        end_date (datetime.date | Unset):
        providers (str | Unset):
        domain (str | Unset):
        compare (GetDashboardDataCompare | Unset):
        override (bool | Unset):
        x_anseo_project (str | Unset):

    Raises:
        errors.UnexpectedStatus: If the server returns an undocumented status code and Client.raise_on_unexpected_status is True.
        httpx.TimeoutException: If the request takes longer than Client.timeout.

    Returns:
        DashboardData | Error
    """

    return (
        await asyncio_detailed(
            id=id,
            client=client,
            window_days=window_days,
            end_date=end_date,
            providers=providers,
            domain=domain,
            compare=compare,
            override=override,
            x_anseo_project=x_anseo_project,
        )
    ).parsed
