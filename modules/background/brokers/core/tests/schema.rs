//! The table and functions of every broker fit each other.

#[test]
fn the_tables_and_functions_are_right() {
    for name in ["nats", "kafka", "rabbitmq", "redis"] {
        let table = match name {
            "nats" => "v2_nats_inbox",
            "kafka" => "v2_kafka_inbox",
            "rabbitmq" => "v2_rabbitmq_inbox",
            _ => "v2_redis_inbox",
        };
        v2_brokers::schema(name, table).expect("a mistake in the table or functions");
    }
}
