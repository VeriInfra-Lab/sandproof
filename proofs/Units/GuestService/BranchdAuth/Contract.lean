import Qedup
import Aeneas
import Extracted.SandproofGuestService.Types
import Extracted.SandproofGuestService.Funs

namespace Proofs.Units.GuestService.BranchdAuth

open Aeneas Aeneas.Std Result
open Extracted.SandproofGuestService
open Extracted.SandproofGuestService.branchd.registry
open Extracted.SandproofGuestService.branchd.http_plane

/-- **Released/unregistered branch 401 gate**: once a branch is unregistered (`branch_active = false`),
EVERY HTTP route (including `/health`, `/init`, and protected routes — even with a previously valid
token) is unconditionally rejected with `401 Unauthorized` and `close = true`. -/
@[qedup.spec id := "decide_http_auth_inactive_always_401", root := "sandproof_guest_service::branchd::http_plane::decide_http_auth"]
def DecideHttpAuthInactiveAlways401 : Prop :=
  ∀ (route : RouteKind) (hdr_ok init_ok : Bool),
    decide_http_auth false route hdr_ok init_ok =
      ok (AuthDecision.RejectUnauthorized true)

/-- **`/health` route gate**: `/health` returns `AllowHealth` iff the branch is active. -/
@[qedup.spec id := "decide_http_auth_health_iff", root := "sandproof_guest_service::branchd::http_plane::decide_http_auth"]
def DecideHttpAuthHealthIff : Prop :=
  ∀ (active hdr_ok init_ok : Bool),
    decide_http_auth active RouteKind.Health hdr_ok init_ok = ok AuthDecision.AllowHealth ↔
      active = true

/-- **Protected route token gate**: protected branch endpoints (`GET/POST /files`, `/exec`,
`/filesystem.*`, `/process.*`) are allowed iff the branch is active AND header token verification
succeeded; wrong/missing/cross-branch tokens are rejected with `401 Unauthorized`. -/
@[qedup.spec id := "decide_http_auth_protected_iff", root := "sandproof_guest_service::branchd::http_plane::decide_http_auth"]
def DecideHttpAuthProtectedIff : Prop :=
  ∀ (active hdr_ok init_ok : Bool),
    decide_http_auth active RouteKind.Protected hdr_ok init_ok = ok AuthDecision.Allow ↔
      (active = true ∧ hdr_ok = true)

/-- **`/init` route token gate**: `/init` requires an active branch AND a matching body token. -/
@[qedup.spec id := "decide_http_auth_init_iff", root := "sandproof_guest_service::branchd::http_plane::decide_http_auth"]
def DecideHttpAuthInitIff : Prop :=
  ∀ (active hdr_ok init_ok : Bool),
    decide_http_auth active RouteKind.Init hdr_ok init_ok = ok AuthDecision.Allow ↔
      (active = true ∧ init_ok = true)

/-- Header token parsing rejects missing or duplicate/invalid `X-Access-Token` headers and
requires both valid token syntax and constant-time SHA-512 digest agreement. -/
@[qedup.spec id := "permits_header_auth_iff", root := "sandproof_guest_service::branchd::registry::permits_header_auth"]
def PermitsHeaderAuthIff : Prop :=
  ∀ (cnt : HeaderTokenCount) (syntax_ok digest_ok : Bool),
    permits_header_auth cnt syntax_ok digest_ok = ok true ↔
      (cnt = HeaderTokenCount.SingleValid ∧ syntax_ok = true ∧ digest_ok = true)

/-- Token syntax validation rejects empty tokens, tokens exceeding `4096` bytes, and any byte
outside printable ASCII `33..=126`. -/
@[qedup.spec id := "valid_token_syntax_bounds", root := "sandproof_guest_service::branchd::registry::valid_token_len"]
def ValidTokenLenBounds : Prop :=
  ∀ (len : Std.Usize),
    valid_token_len len = ok true ↔ (1 ≤ len.val ∧ len.val ≤ 4096)

@[qedup.spec id := "valid_token_byte_bounds", root := "sandproof_guest_service::branchd::registry::valid_token_byte"]
def ValidTokenByteBounds : Prop :=
  ∀ (b : Std.U8),
    valid_token_byte b = ok true ↔ (33 ≤ b.val ∧ b.val ≤ 126)

/-- Branch registration rejects empty/`> 256`-byte/path-injecting (`/` or `\0`) or
`.`/`..` `branch_id`s, and rejects `keeper_pid = Some(0)` or `pid > i32::MAX`. -/
@[qedup.spec id := "valid_branch_id_meta_iff", root := "sandproof_guest_service::branchd::registry::valid_branch_id_meta"]
def ValidBranchIdMetaIff : Prop :=
  ∀ (len : Std.Usize) (has_bad is_dot : Bool),
    valid_branch_id_meta len has_bad is_dot = ok true ↔
      (1 ≤ len.val ∧ len.val ≤ 256 ∧ has_bad = false ∧ is_dot = false)

@[qedup.spec id := "valid_keeper_pid_rejects_zero", root := "sandproof_guest_service::branchd::registry::valid_keeper_pid"]
def ValidKeeperPidRejectsZero : Prop :=
  ∀ (pid : Option Std.U32),
    valid_keeper_pid pid = ok true ↔
      (∀ p, pid = some p → 1 ≤ p.val ∧ p.val ≤ 2147483647)

/-- Cross-branch process signal isolation: signaling a PID is permitted iff the branch is active
AND the PID belongs to this branch's own command table. -/
@[qedup.spec id := "permits_branch_signal_iff", root := "sandproof_guest_service::branchd::http_plane::permits_branch_signal"]
def PermitsBranchSignalIff : Prop :=
  ∀ (active in_table : Bool),
    permits_branch_signal active in_table = ok true ↔ (active = true ∧ in_table = true)

end Proofs.Units.GuestService.BranchdAuth
