UPDATE sessions SET can_mutate = can_mutate | (client_verified << 1) | (insecure << 2);
