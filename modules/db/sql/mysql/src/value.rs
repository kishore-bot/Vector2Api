//! Values between the program and MySQL. A value is bound by the kind of its
//! column, and a number that the server sends as text is read by that kind, never
//! by the type the server reports.

use mysql_async::Value;
use v2_db::datum::Datum;
use v2_db::driver::Fault;
use v2_db::model::Kind;

use crate::time;

/// A value that goes into a statement as one place: a scalar, bound by its kind.
///
/// # Errors
/// The value does not suit the kind (a decimal with too many digits, a bytes value).
pub fn scalar(datum: &Datum, kind: Kind) -> Result<Value, Fault> {
    // The core gives a JSON field its document.
    if kind == Kind::Json && !matches!(datum, Datum::Null | Datum::Text(_)) {
        return Err(Fault::Broken("a JSON value is not a document".into()));
    }
    Ok(match datum {
        Datum::Null => Value::NULL,
        Datum::Bool(flag) => Value::Int(i64::from(*flag)),
        Datum::Int(number) => Value::Int(*number),
        // As text, so that a number with too many places is refused and not rounded.
        Datum::Float(number) if number.is_finite() && kind == Kind::Decimal => {
            let text = number.to_string();
            check_decimal(&text)?;
            Value::Bytes(text.into_bytes())
        }
        Datum::Float(number) if number.is_finite() => Value::Double(*number),
        Datum::Float(_) => return Err(Fault::Form("NaN and infinity cannot be stored".into())),
        Datum::Text(text) => {
            if kind == Kind::Decimal {
                check_decimal(text)?;
            }
            Value::Bytes(text.as_bytes().to_vec())
        }
        Datum::Time(micros) => time::to_value(*micros)?,
        Datum::Duration(micros) => Value::Int(*micros),
        Datum::Bytes(raw) if kind == Kind::Bytes => Value::Bytes(raw.to_vec()),
        Datum::Bytes(_) => return Err(Fault::Form("bytes are not stored in this column".into())),
        Datum::List(_) => return Err(Fault::Broken("a list was given where one value belongs".into())),
    })
}

/// A decimal as MySQL keeps it: `DECIMAL(38,10)`. MySQL rounds more decimals in
/// strict mode without an error, so the excess is refused here. Zeros at the end
/// do not count, as in 1.0.0.
///
/// # Errors
/// The text is not a decimal, or it has more than 10 decimal places or more than
/// 28 whole digits.
pub fn check_decimal(text: &str) -> Result<(), Fault> {
    let body = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty()) || !digits(whole) || !digits(fraction) {
        return Err(Fault::Form("a decimal value is not a number".into()));
    }
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() > 10 || whole.trim_start_matches('0').len() > 28 {
        return Err(Fault::Form(
            "MySQL keeps 10 decimal places and 28 whole digits, so this decimal does not fit".into(),
        ));
    }
    Ok(())
}

/// One cell of a result as a datum, by the kind of its column. The server may send
/// a number as text (a sum is a decimal): it is read as the kind says.
///
/// # Errors
/// The value does not have the form of its kind.
pub fn datum(kind: Kind, value: &Value) -> Result<Datum, Fault> {
    let bad = || Fault::Form(format!("a value does not fit a {kind:?} column"));
    Ok(match value {
        Value::NULL => Datum::Null,
        Value::Int(number) => match kind {
            Kind::Bool => Datum::Bool(*number != 0),
            Kind::Int | Kind::Duration => Datum::Int(*number),
            Kind::Float => Datum::Float(to_float(*number).ok_or_else(bad)?),
            Kind::Decimal | Kind::Text | Kind::Uuid => Datum::Text(number.to_string().into()),
            _ => return Err(bad()),
        },
        Value::UInt(number) => match kind {
            Kind::Int | Kind::Duration => Datum::Int(i64::try_from(*number).map_err(|_| bad())?),
            Kind::Decimal | Kind::Text | Kind::Uuid => Datum::Text(number.to_string().into()),
            _ => return Err(bad()),
        },
        Value::Double(number) => match kind {
            Kind::Float if number.is_finite() => Datum::Float(*number),
            _ => return Err(bad()),
        },
        Value::Float(number) => match kind {
            Kind::Float if number.is_finite() => Datum::Float(f64::from(*number)),
            _ => return Err(bad()),
        },
        Value::Bytes(raw) if kind == Kind::Bytes => Datum::Bytes(raw.as_slice().into()),
        Value::Bytes(raw) => text_datum(kind, raw).ok_or_else(bad)?,
        Value::Date(year, month, day, hour, minute, second, micro) => match kind {
            Kind::Date => Datum::Text(time::date_text(*year, *month, *day).into()),
            Kind::Time => Datum::Time(time::from_parts(*year, *month, *day, *hour, *minute, *second, *micro)?),
            _ => return Err(bad()),
        },
        // `TIME(6)` of a column that holds a time of day.
        Value::Time(false, 0, hour, minute, second, micro) if kind == Kind::TimeOfDay => {
            let seconds = i64::from(*hour) * 3600 + i64::from(*minute) * 60 + i64::from(*second);
            Datum::Text(v2_schema::time_text(seconds * 1_000_000 + i64::from(*micro)).into())
        }
        Value::Time(..) => return Err(bad()),
    })
}

/// A text or number as bytes, by the kind.
fn text_datum(kind: Kind, raw: &[u8]) -> Option<Datum> {
    let text = std::str::from_utf8(raw).ok()?;
    Some(match kind {
        Kind::Text | Kind::Uuid | Kind::Date => Datum::Text(text.into()),
        Kind::Decimal => Datum::Text(short_decimal(text).into()),
        Kind::TimeOfDay => Datum::Text(v2_schema::time_of_day(text).map(v2_schema::time_text)?.into()),
        Kind::Json => Datum::Text(crate::json::compact(raw).ok()?.into()),
        Kind::Int | Kind::Duration => Datum::Int(text.trim().parse().ok()?),
        Kind::Float => {
            let number: f64 = text.trim().parse().ok()?;
            if !number.is_finite() {
                return None;
            }
            Datum::Float(number)
        }
        Kind::Bool => Datum::Bool(match text.trim() {
            "0" => false,
            "1" => true,
            _ => return None,
        }),
        // `datum` reads bytes before it looks for a text.
        Kind::Time | Kind::Bytes => return None,
    })
}

/// The server writes every place of its column (`1.5000000000`). The zeros at the
/// end say nothing, and SQLite and the writer of the value do not have them.
fn short_decimal(text: &str) -> &str {
    match text.contains('.') {
        true => text.trim_end_matches('0').trim_end_matches('.'),
        false => text,
    }
}

fn to_float(number: i64) -> Option<f64> {
    // Exact up to 2^53, the largest whole number a double keeps.
    (number.unsigned_abs() <= 1 << 53).then_some(number as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimals_keep_ten_places_and_zeros_at_the_end_do_not_count() {
        assert!(check_decimal("1.5000000000000").is_ok());
        assert!(check_decimal("1.00000000001").is_err());
        assert!(check_decimal(&"9".repeat(28)).is_ok());
        assert!(check_decimal(&"9".repeat(29)).is_err());
        assert!(check_decimal("1.2.3").is_err());
        assert!(check_decimal("-").is_err());
    }

    #[test]
    fn a_decimal_comes_back_without_the_zeros_of_its_column() {
        for (sent, read) in
            [("1.5000000000", "1.5"), ("100.0000000000", "100"), ("0.0000000000", "0"), ("-2.0500000000", "-2.05"), ("100", "100")]
        {
            assert_eq!(datum(Kind::Decimal, &Value::Bytes(sent.as_bytes().to_vec())).unwrap(), Datum::Text(read.into()));
        }
        // Only a decimal: a text is given as it is.
        assert_eq!(datum(Kind::Text, &Value::Bytes(b"1.50".to_vec())).unwrap(), Datum::Text("1.50".into()));
    }

    #[test]
    fn a_sum_sent_as_text_is_read_as_its_kind() {
        assert!(matches!(datum(Kind::Int, &Value::Bytes(b"12".to_vec())), Ok(Datum::Int(12))));
        assert!(matches!(datum(Kind::Bool, &Value::Int(1)), Ok(Datum::Bool(true))));
        assert!(datum(Kind::Int, &Value::Bytes(b"x".to_vec())).is_err());
    }

    #[test]
    fn a_float_for_a_decimal_is_never_rounded() {
        assert!(scalar(&Datum::Float(0.5), Kind::Decimal).is_ok());
        assert!(scalar(&Datum::Float(1e-11), Kind::Decimal).is_err());
    }

    #[test]
    fn a_json_column_takes_its_document_and_no_list() {
        let document = Datum::Text(r#"[1,"a"]"#.into());
        assert_eq!(scalar(&document, Kind::Json).unwrap(), Value::Bytes(br#"[1,"a"]"#.to_vec()));
        let list = Datum::List(vec![Datum::Int(1)].into());
        assert!(scalar(&list, Kind::Json).is_err());
        assert!(scalar(&list, Kind::Text).is_err());
    }

    #[test]
    fn a_bool_is_a_number_on_the_wire() {
        assert_eq!(scalar(&Datum::Bool(true), Kind::Bool).unwrap(), Value::Int(1));
    }
}

#[cfg(test)]
mod bytes_tests {
    use super::*;

    #[test]
    fn bytes_go_and_come_back_unchanged() {
        let sent = scalar(&Datum::Bytes(vec![0, 255].into()), Kind::Bytes).unwrap();
        assert_eq!(sent, Value::Bytes(vec![0, 255]));
        assert_eq!(datum(Kind::Bytes, &sent).unwrap(), Datum::Bytes(vec![0, 255].into()));
        assert!(scalar(&Datum::Bytes(vec![0].into()), Kind::Text).is_err());
    }
}
