mod binding;
mod catalog;
mod hook;
mod load;

use serde_json::Value;

fn result(reply: &Value) -> &Value {
    &reply["result"]["structuredContent"]
}
