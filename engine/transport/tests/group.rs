//! Several servers on one port. Here they share a process, but each has its own
//! socket and knows nothing of the others, as separate processes do.

mod support;

use std::collections::HashSet;
use std::net::UdpSocket;

use bytes::Bytes;
use http::{Method, StatusCode};
use support::{Client, Identity, LOOPBACK, Server, soon};
use v2_core::Response;
use v2_runtime::{Reply, Route};
use v2_transport::{Limits, Listen, Seat, open_group};

/// `GET /seat` answers with the number of the server.
fn seat_route(index: usize) -> Route {
    Route::new(Method::GET, "/seat", move |_, _| {
        Reply::Now(Response::json(index.to_string().into_bytes()))
    })
}

fn serve_group(sockets: &[UdpSocket], limits: &Limits) -> Vec<Server> {
    let identity = Identity::new();
    let seats = (0..).zip(sockets);
    seats
        .map(|(index, socket)| {
            let seat = Seat::new(index, sockets.len()).unwrap();
            let listen = Listen::Shared(socket.try_clone().unwrap(), seat);
            identity.serve(listen, vec![seat_route(index)], limits.clone())
        })
        .collect()
}

async fn seat_of(client: &Client) -> Bytes {
    let answer = soon(client.get("/seat")).await.unwrap();
    assert_eq!(answer.status, StatusCode::OK);
    answer.body
}

#[tokio::test]
async fn new_clients_reach_every_server() {
    let sockets = open_group(LOOPBACK.parse().unwrap(), 4).unwrap();
    let servers = serve_group(&sockets, &Limits::default());
    let mut seats = HashSet::new();
    for _ in 0..80 {
        let client = Client::connect(&servers[0]).await;
        seats.insert(seat_of(&client).await);
    }
    assert_eq!(seats.len(), 4);
}

#[tokio::test]
async fn a_client_that_changes_its_network_keeps_its_server() {
    let sockets = open_group(LOOPBACK.parse().unwrap(), 2).unwrap();
    // With 21 clients one server has more than half of its limit, so it also
    // asks some of them to repeat their first packet.
    let limits = Limits {
        max_connections: 20,
        ..Limits::default()
    };
    let servers = serve_group(&sockets, &limits);
    let mut clients = Vec::new();
    for _ in 0..21 {
        let client = Client::connect(&servers[0]).await;
        let seat = seat_of(&client).await;
        clients.push((client, seat));
    }
    for (client, seat) in &clients {
        for _ in 0..3 {
            let other = UdpSocket::bind(LOOPBACK).unwrap();
            client.endpoint.rebind(other).unwrap();
            assert_eq!(seat_of(client).await, seat);
        }
    }
}

#[test]
fn clients_of_a_dead_server_learn_it_at_once() {
    let runtime = || tokio::runtime::Runtime::new().unwrap();
    let identity = Identity::new();
    let sockets = open_group(LOOPBACK.parse().unwrap(), 2).unwrap();
    let start = |index: usize| {
        let seat = Seat::new(index, 2).unwrap();
        let listen = Listen::Shared(sockets[index].try_clone().unwrap(), seat);
        identity.serve(listen, vec![seat_route(index)], Limits::default())
    };
    let clients = runtime();
    let _enter = clients.enter();
    let first = runtime();
    let servers = first.block_on(async { [start(0), start(1)] });
    let client = clients.block_on(async {
        let client = Client::connect(&servers[0]).await;
        seat_of(&client).await;
        client
    });
    // Like a crash: no goodbye reaches the client.
    first.shutdown_background();

    let second = runtime();
    let _servers = second.block_on(async { [start(0), start(1)] });
    clients.block_on(async {
        assert!(soon(client.get("/seat")).await.is_err());
        let reason = client.conn.closed().await;
        assert!(
            matches!(reason, quinn::ConnectionError::Reset),
            "{reason:?}"
        );
        let again = Client::connect(&servers[0]).await;
        seat_of(&again).await;
    });
}
