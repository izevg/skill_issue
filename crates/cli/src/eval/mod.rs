mod fixtures;
mod parity;
mod replay;

use crate::{
    args::{Eval, EvalAction},
    output::{Carrier, Failure},
};

pub(crate) fn run(args: Eval, carrier: Carrier) -> Result<(), Failure> {
    match args.action {
        Some(EvalAction::Parity(args)) => parity::run(args),
        None => replay::run(args, carrier),
    }
}
