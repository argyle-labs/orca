UPDATE sessions SET client_verified = (can_mutate >> 1) & 1, insecure = (can_mutate >> 2) & 1, can_mutate = can_mutate & 1;
