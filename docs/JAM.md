# Ouroboros Jam: playing live together

Ouroboros Jam lets you play live with other people over the internet. Each
player sends their sound to a jam server, which mixes everyone and sends each
player the mix of the others. You hear everyone else as they play.

How tight it feels depends on distance and connection. Players within roughly
500–1,000 miles of each other, on wired Ethernet, usually hear each other
20–40 ms late, which is about like standing a few metres apart on stage.
The Jam tab shows your delay: green is under 30 ms, yellow under 50 ms, red
is too late to play tightly.

## Joining a session

1. Open the **Jam** tab.
2. Type your name, the session code you were given, and the server address
   (for example `jam.example.net` or `203.0.113.7`; add `:port` if it isn't
   the usual 22150).
3. Press **Join**.

**Send** sets how loud you are to the others. You send what you hear of
yourself: your input and your loops. **Others** sets how loud the others are
to you.

Ouroboros needs to run at **48 kHz** for the jam (the app does by default;
in Bitwig, set the audio engine to 48 kHz).

## Hosting a session

The quickest way: press **Host a session here** in the Jam tab. Your copy of
Ouroboros becomes the server and joins it. The others join with your
computer's address.

To keep a server running all the time (on a home server, say), run the
server on its own:

```sh
ouroboros-jam --code your-secret-code          # listens on UDP port 22150
ouroboros-jam --port 22160 --code your-secret-code
```

or in Docker, from the top folder of the source:

```sh
echo "OUROBOROS_JAM_CODE=your-secret-code" > jam/.env
docker compose -f jam/docker-compose.yml up -d --build
```

### Letting people in from the internet

The jam travels as UDP. Cloudflare Tunnel doesn't carry it, so people outside
your home reach the server through your router:

1. Give the server computer a fixed address on your home network (a DHCP
   reservation in the router).
2. In the router's settings, forward **UDP port 22150** to that address
   (often under *Port forwarding*, *NAT* or *Applications*).
3. Give your friends your public address (search "what is my IP" from home),
   or a name that points to it.

Use a session code so only the people you invite can join.

## How it works

- Sound is coded with Opus in 5 ms frames at 160 kbit/s (stereo), in its
  low-delay mode. Each player uses about 200 kbit/s each way.
- Each end holds a small buffer to even out the network. It starts at 5 ms,
  grows when packets arrive unevenly, and shrinks again when things settle.
- Missing packets are filled in by Opus, so a lost packet is a tiny smear
  instead of a click.
- Up to 8 players in a session.
- Tests: `cargo test -p ouroboros-jam`. On a quiet machine, `JAM_DELAY_LIMIT_MS=40` also
  holds the measured delay between two players to live-playing standards.

Coming next: per-player volume and mute, invite links, a `/jam` command for
the Wildo's World Discord bot, a loop-synced mode for players too far apart to
play live, and sending loops between players.
