export ERGO_AERON_SYS_FROM_SOURCE := "1"

# =============================================================================
# Dev Utilities
# =============================================================================

# Show all available tasks
list:
  just --list

# Automatically format and fix Clippy warnings
fix:
  cd ticker-example && cargo fmt --all && cd -
  cd ticker-example && cargo clippy --allow-dirty --allow-staged --fix && cd -

# =============================================================================
# Docker Builds
# =============================================================================

# Build the same images as CI
docker-build:
  ../scripts/docker-examples.sh

# =============================================================================
# K8s Deployment
# =============================================================================

# Deploy the dummy-example pod to Kubernetes
k8s-deploy context="kind-kind":
  kubectl --context {{context}} apply -f pod.yml

# Delete the dummy-example pod from Kubernetes
k8s-clean context="kind-kind":
  kubectl --context {{context}} delete pod dummy-example

# =============================================================================
# Runtime
# =============================================================================

# Run the pinned Aeron Archive and Media Driver with Java.
run-aeron-archive-driver:
  just --justfile ../.justfile run-aeron-archive-driver
