use ergo_aeron::AeronClaim;

#[inline(never)]
fn abort_probe(claim: AeronClaim<'_>) {
    claim.abort();
}

fn main() {
    // Keep a callable function in both builds without fabricating a live claim.
    std::hint::black_box(abort_probe as fn(AeronClaim<'_>));
}
