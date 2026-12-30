//! A route is either paired with one named tool, excluded with a reason,
//! or awaiting review. A pending review never makes an endpoint discoverable.

use super::*;
use crate::service::mcp_tools;
use std::collections::BTreeSet;

fn verify(routes: &[Operation], tools: &[McpToolDoc]) -> Result<(), String> {
    let mut keys = BTreeSet::new();
    for route in routes {
        let key = (route.method, route.path);
        if !keys.insert(key) {
            return Err(format!("duplicate route {key:?}"));
        }
        match route.discovery {
            Listed(name) => {
                if tools.iter().filter(|tool| route.advertises(tool)).count() != 1 {
                    return Err(format!("{key:?} requires exactly one {name} tool"));
                }
            }
            Excluded(reason) | PendingReview(reason) if reason.trim().is_empty() => {
                return Err(format!("missing exclusion reason for {key:?}"));
            }
            _ => {}
        }
    }
    for tool in tools {
        if !routes.iter().any(|route| route.advertises(tool)) {
            return Err(format!(
                "tool {} is not approved for {:?}",
                tool.name, tool.http
            ));
        }
    }
    Ok(())
}

#[test]
fn every_operation_has_an_explicit_discovery_policy_and_the_raw_catalog_agrees() {
    let tools = mcp_tools::tools();
    let routes = [OPEN, UPLOAD, PROTECTED].concat();
    assert_eq!(routes.len(), 135);
    assert!(
        routes
            .iter()
            .any(|op| op.path == "/v1/runtime/apps/{page}/code"
                && matches!(op.discovery, Excluded(_)))
    );
    assert_eq!(OPEN.len(), 2);
    assert_eq!(tools.len(), 83);
    assert_eq!(
        routes
            .iter()
            .filter(|route| matches!(route.discovery, PendingReview(_)))
            .count(),
        30
    );
    assert_eq!(
        routes
            .iter()
            .filter(|route| matches!(route.discovery, Excluded(_)))
            .count(),
        22
    );
    assert!(OPEN
        .iter()
        .all(|route| matches!(route.discovery, Excluded(_))));
    verify(&routes, &tools).unwrap();
}

#[test]
fn missing_duplicate_wrong_method_path_or_name_cannot_pass_review() {
    let tools = mcp_tools::tools();
    let tool = &tools[0];
    let route = *PROTECTED
        .iter()
        .find(|route| route.advertises(tool))
        .unwrap();
    let single = std::slice::from_ref(tool);
    assert!(verify(&[route], &[]).is_err());
    assert!(verify(&[], single).is_err());
    assert!(verify(&[route, route], single).is_err());
    assert!(verify(&[route], &[tool.clone(), tool.clone()]).is_err());
    for invalid in [
        Operation {
            method: "put",
            ..route
        },
        Operation {
            path: "/v1/wrong",
            ..route
        },
        Operation {
            discovery: Listed("wrong"),
            ..route
        },
        Operation {
            discovery: PendingReview("sensitive"),
            ..route
        },
        Operation {
            discovery: Excluded("private"),
            ..route
        },
    ] {
        assert!(!invalid.advertises(tool));
        assert!(verify(&[invalid], single).is_err());
    }
}

#[test]
fn unapproved_operations_stay_private_even_with_an_accidental_catalog_entry() {
    let mut tool = mcp_tools::tools().remove(0);
    for route in [OPEN, PROTECTED].concat() {
        if matches!(route.discovery, Listed(_)) {
            continue;
        }
        tool.http.path = route.path;
        tool.http.method = match route.method {
            "get" => "GET",
            "post" => "POST",
            "patch" => "PATCH",
            "delete" => "DELETE",
            _ => panic!("unrecognized verb"),
        };
        assert!(!is_discoverable(&tool));
        assert!(verify(&[route], std::slice::from_ref(&tool)).is_err());
    }
    for discovery in [Excluded(""), PendingReview("  ")] {
        assert!(verify(
            &[Operation {
                discovery,
                ..OPEN[0]
            }],
            &[]
        )
        .is_err());
    }
}
