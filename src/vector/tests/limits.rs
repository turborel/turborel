//! Unit tests of the limits a function checks before it makes a value of
//! each dimension of a sparse vector.

use super::*;
use crate::functions::ScalarFunction;

fn call(name: &str, args: &[Value]) -> Result<Value> {
    functions().into_iter().find(|f| f.name() == name).unwrap().call(args)
}

fn text(s: &str) -> Value {
    Value::Char(s.into())
}

/// A sparse FLOAT32 vector of the most dimensions, with one value.
fn widest() -> Value {
    sparse(Element::Float32, MAX_SPARSE_DIMS, &[(7, 0.5_f64)])
}

/// Verifies: [EXTENSION] vector_standard §3.1 R3.4, §7.1 VECTOR_QUANTIZE to
/// INT8 or BINARY and VECTOR_DEQUANTIZE of a sparse vector of more
/// dimensions than a dense vector has are refused, SQLSTATE 22003.
/// Regression test: each made a value of every dimension first, 2^31 - 1
/// of them, before the count was checked.
#[test]
fn quantizing_a_wide_sparse_vector_is_refused_first() {
    for args in [vec![widest(), text("INT8")], vec![widest(), text("BINARY")]] {
        assert_eq!(call("VECTOR_QUANTIZE", &args).unwrap_err().sqlstate().as_str(), "22003");
    }
    assert_eq!(call("VECTOR_DEQUANTIZE", &[widest(), Value::Approx(1.0), Value::Approx(0.0)]).unwrap_err().sqlstate().as_str(), "22003");
}

/// Verifies: [EXTENSION] vector_standard §3.1 R3.4, §5.2 FROM_VECTOR and
/// FROM_VECTOR_CLOB of a sparse vector written dense refuse more
/// dimensions than a dense vector has, SQLSTATE 22003, and write one of
/// the most dense dimensions. Regression test: the text of every
/// dimension was written first, and FROM_VECTOR_CLOB had no bound at all.
#[test]
fn a_wide_sparse_vector_is_not_written_dense() {
    for name in ["FROM_VECTOR", "FROM_VECTOR_CLOB"] {
        assert_eq!(call(name, &[widest(), text("DENSE")]).unwrap_err().sqlstate().as_str(), "22003");
    }
    let most = sparse(Element::Float32, MAX_DIMS, &[(0, 1.0_f64)]);
    assert!(matches!(call("FROM_VECTOR_CLOB", &[most, text("DENSE")]).unwrap(), Value::Lob(_)));
}

/// Verifies: [EXTENSION] vector_standard §6.4 VECTOR_CONCAT of sparse
/// vectors walks their stored values alone. Two of many dimensions join
/// at once, and a sum of dimensions past a sparse vector's most is
/// SQLSTATE 22003.
#[test]
fn concatenating_wide_sparse_vectors_walks_stored_values() {
    let (a, b) = (sparse(Element::Float32, 1_000_000_000, &[(1, 2.0_f64)]), sparse(Element::Float32, 1_000_000_000, &[(0, 3.0_f64)]));
    let joined = call("VECTOR_CONCAT", &[a, b]).unwrap();
    assert_eq!(VECTOR.text(&joined), "[2000000000,[1,1000000000],[2,3]]");
    assert_eq!(call("VECTOR_CONCAT", &[widest(), widest()]).unwrap_err().sqlstate().as_str(), "22003");
}
