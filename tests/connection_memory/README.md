# connection_memory

What a connection of the host server and of the client holds in memory: idle at a high message limit, during and
after messages at the limit, and after it ended. A counting allocator tells the server's thread from the clients'.
