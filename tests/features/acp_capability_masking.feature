Feature: ACP capability masking

  ACP hosting must remove host-delegated terminal and filesystem capabilities
  from the initialize request before the request reaches the sandboxed agent.

  Scenario: ACP initialize masks blocked capabilities before forwarding
    Given ACP stdin contains an initialize request with blocked capabilities and a follow-up request
    When the protocol session runs with ACP initialize rewriting enabled
    Then the protocol session succeeds
    And the container stdin matches the expected bytes

  Scenario: Malformed ACP initialize is forwarded unchanged
    Given ACP stdin contains malformed initialize bytes
    When the protocol session runs with ACP initialize rewriting enabled
    Then the protocol session succeeds
    And the container stdin matches the expected bytes

  Scenario: ACP initialize without blocked capabilities stays unchanged
    Given ACP stdin contains initialize without blocked capabilities
    When the protocol session runs with ACP initialize rewriting enabled
    Then the protocol session succeeds
    And the container stdin matches the expected bytes

  Scenario: Default session options forward blocked initialize unchanged
    Given ACP stdin contains a blocked initialize request with a follow-up request expected unchanged
    When the protocol session runs with default options
    Then the protocol session succeeds
    And the container stdin matches the expected bytes
