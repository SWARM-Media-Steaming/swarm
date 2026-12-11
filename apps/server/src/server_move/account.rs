//! Both computers must be signed in to the same SWARM account. Each asks the
//! SWARM service separately, with its own sign-in, so neither has to believe
//! the other and neither ever sees the other's token.

use super::{MoveError, Tuning};
use crate::AccountToken;
use swarm_core::rest::{MoveProofStatus, MoveRole};
use swarm_stun_client::{StunClient, StunClientError};

pub(super) async fn check_same_account(
    account: &AccountToken,
    session: &str,
    role: MoveRole,
    tuning: &Tuning,
) -> Result<(), MoveError> {
    let client = StunClient::new(&account.service_url);
    let deadline = tokio::time::Instant::now() + tuning.account_wait;
    loop {
        let answer = tokio::time::timeout_at(
            deadline,
            client.desktop_move_proof(&account.token, session, role),
        )
        .await;
        match answer {
            Ok(Ok(MoveProofStatus::Matched)) => return Ok(()),
            Ok(Ok(MoveProofStatus::Mismatched)) => {
                return Err(MoveError::failed(
                    "The two computers are signed in to different SWARM accounts. Sign in to the same account on both, then try again.",
                ))
            }
            Ok(Ok(MoveProofStatus::Waiting)) => {}
            Ok(Err(StunClientError::Api { status: 404 | 405, .. })) => {
                return Err(MoveError::failed(
                    "The SWARM service cannot confirm moves yet. Try again later.",
                ))
            }
            Ok(Err(StunClientError::Api { status: 401 | 403, .. })) => {
                return Err(MoveError::failed(
                    "The SWARM sign-in on this computer is no longer valid. Sign in again, then try again.",
                ))
            }
            // The service is busy or briefly unreachable.
            Ok(Err(_)) | Err(_) => {}
        }
        if tokio::time::Instant::now() + tuning.account_poll >= deadline {
            return Err(MoveError::failed(
                "SWARM could not confirm that both computers use the same account. Check that both are online, then try again.",
            ));
        }
        tokio::time::sleep(tuning.account_poll).await;
    }
}
