---
level: basic
---

# WireWeaver and ASN.1

ASN.1, Abstract Syntax Notation One, is the ITU-T's notation for describing messages, in use since the 1980s. It
describes structure only, and separate encoding rules turn values into bytes. Mobile networks, vehicles talking to each
other, certificates and network management all run on it. Its packed encoding is the format closest to [[ShrinkWrap]] in
size, and the two let types grow in similar ways. They differ in what a reader has to know beforehand and in what it
costs to start.

## What each one is

An ASN.1 module declares types such as `SEQUENCE`, `CHOICE`, `ENUMERATED` and `INTEGER (0..4095)`, with constraints on
values and sizes. One module can be encoded by several sets of rules:

- BER, a tag, a length and a value for every field, and its canonical form DER, which certificates sign;
- PER, packed encoding without tags, in an aligned and an unaligned variant (UPER);
- OER, aligned to octets and faster to process than PER;
- XER and JER, XML and JSON, for debugging and tools.

[[ShrinkWrap]] is one encoding of Rust types derived with `#[derive_shrink_wrap]`. Like UPER, it packs bits and writes
no tags. Layout directives play the role of ASN.1's constraints, such as a number written in exactly 12 bits.

## Where ASN.1 is used

| Field | Specification | Encoding |
|---|---|---|
| 5G radio control between phone and base station | 3GPP TS 38.331, RRC | Unaligned PER |
| 5G core network signalling | 3GPP TS 38.413, NGAP | Aligned PER |
| LTE positioning | 3GPP TS 37.355, LPP | Unaligned PER |
| Vehicle-to-vehicle messages in Europe | ETSI EN 302 637-2 and -3, CAM and DENM | Unaligned PER |
| Vehicle-to-vehicle messages in the United States | SAE J2735 | Unaligned PER |
| Certificates | RFC 5280, X.509 | DER |
| Directory and network management | RFC 4511 (LDAP), RFC 3417 (SNMP) | Restricted BER |
| Payment cards | EMV | BER-TLV |
| Air traffic controller and pilot messages | ICAO ATN, CPDLC | PER |

The 3GPP radio protocols show why PER exists. Every bit sent over a shared radio channel costs spectrum. The constraints
let PER write a number from 0 to 1023 in exactly 10 bits.

## Side by side

| | ASN.1 with UPER | WireWeaver with [[ShrinkWrap]] |
|---|---|---|
| Definition | An ASN.1 module | A Rust trait and Rust types |
| Encodings of one definition | BER, DER, PER, OER, XER, JER and more | ShrinkWrap only |
| Field sizes | From the constraints, to the bit | From the type, or to the bit by layout directives |
| Growth | Only types marked `...` from their first version | Every struct and enum unless marked final |
| Cost of an added field | The field, with a length and a presence bitmap | The field alone |
| Calls and replies | Not part of ASN.1; each protocol defines its own procedures | Methods, properties and streams |
| Reading without the specification | Not possible for PER | Optional: the device keeps its [[introspection]] data in flash and sends it on request |
| Tools | asn1c, rasn, asn1tools, ESA's ASN1SCC; commercial compilers | One crate, derives and the `ww` tool |
| Rust | `rasn` is `no_std` but needs an allocator | `no_std` without an allocator |

[Why a wire format of its own](../intro/wire_format.md#shrinkwrap-and-asn1-uper) compares UPER and ShrinkWrap on eight
messages. It also shows the bytes that an added field costs in each.

## Growing a type

In ASN.1, a type can grow only if its first version has an extension marker, `...`. A new field goes after the marker,
at the end. A PER decoder that does not know the field skips it, because each addition travels with its own length. The
3GPP specifications add conventions on top, such as an empty `nonCriticalExtension` at the end of a message, kept for a
later release to fill.

In [[ShrinkWrap]], every struct and enum can grow unless it is marked as final. A nested struct stores its size, often
in a single 4-bit nibble, and a new field goes at its end with a default. The [[evolution checker]] compares each change
with the saved [[snapshot]] and names the version bump it needs.

## The cost of the notation

The full ASN.1 notation is large: information object classes, parameterized types and constraints that refer to other
types. One maintained open-source compiler states that no open-source compiler supports all of it. Two widely used
compilers have been reported to disagree on the UPER bytes of an extensible constraint that a later type narrows.

BER parsers have a long security history, because a parser follows lengths and tags from untrusted input. Examples are
the Microsoft ASN.1 library bulletin MS04-007 and a 2021 heap overflow in NSS, CVE-2021-43527. RFC 4120 calls decoding
fully general BER "fraught with peril". PER and [[ShrinkWrap]] readers face the same risk from the lengths they read,
and the ShrinkWrap reader is fuzzed for it in its own repository.

## Types and the shape of an API

| | ASN.1 with UPER | WireWeaver with [[ShrinkWrap]] |
|---|---|---|
| Types | Integers of any size with value ranges, reals, strings of many alphabets, bit and octet strings, lists of a fixed or bounded size, `CHOICE`, `OPTIONAL` and `DEFAULT`, parameterized and recursive types; no maps or units | Integers of any width up to 64 bits and 128-bit ones, `f32`, `f64`, strings, lists, fixed arrays, `Option`, `Result`, tuples, structs, enums with data, generics and recursive types; [[bounds]] and units in the type; no map type |
| Items found by a key | Information object sets: a table keyed by an object identifier picks a field's type, as for X.509's algorithm parameters | None: a list of pairs; in an API, a [[keyed array]] |
| Identity of an API | Object identifiers name modules in a worldwide registration tree; a PER message carries none | Nothing in a value's bytes; the [[API hash]] names an API's revision |
| Shared interfaces | Modules imported by object identifier; widely reused modules such as those of X.509 | Types of any crate, such as `ww_si`'s units and `ww_version`'s versions |
| Errors | None in the notation; protocols define their own, such as ROSE's operations with `ERRORS` | Each method's own error type, [[common errors]] such as `Busy`, and framework errors that name where they arose |

ASN.1 reaches further than [[ShrinkWrap]] with constraints. A value range, a size range or an alphabet shrinks the PER
encoding, and a parameterized type works like a generic. ShrinkWrap picks the width in the type, so `U12` is 12 bits,
and a `Range` bound is checked on decode without changing the bytes.

ASN.1 has no units, and Dubuisson's book carries one in a comment: `-- in Centigrade scale`. A `Fixed` in ShrinkWrap
holds its unit and scale in the type, at no cost in bytes.

## Metadata, languages and tools

| | ASN.1 with UPER | WireWeaver with [[ShrinkWrap]] |
|---|---|---|
| Metadata of an item | Constraints that the encoders check and that shrink PER; comments never reach the code; 3GPP marks presence rules in comments such as `-- Need M` | Units and [[bounds]] in the type; doc comments reach rustdoc and the API's description |
| Languages | No official compiler: commercial ones for C, C++, C# and Java, open-source asn1c, asn1tools and Erlang's | Rust; C99 for reading and writing; Python and other dynamic readers from the type's description |
| Tools | About 130 Wireshark dissectors generated from ASN.1 modules, among them those of NR RRC, NGAP and X.509 | `ww api check` and `diff` for type changes; a conformance corpus shared by the Rust, C and Python readers |
| Maturity | Standardized in 1984 as X.409, now ITU-T X.680; in every mobile network, certificate and LDAP server | Started with WireWeaver in 2020; pre-1.0, 0.1 on crates.io; golden bytes in a conformance corpus guard the format |

ASN.1 is the oldest and most widely deployed format here, with tools from several vendors. Its constraints
are formal and checked, as ShrinkWrap's [[bounds]] are. Its comments are not, so 3GPP writes machine-read presence
rules inside comments. ROSE, the operation layer above ASN.1, can cancel an operation that lists the `cancelled`
error.

## Which one fits

ASN.1 fits protocols that many vendors implement independently from one written standard, and that live for decades. It
is required wherever a standard uses it: radio, vehicle communication, certificates and payment cards.

WireWeaver fits a device and its host, written by one team in Rust. The API is defined once in code, and the device can
describe itself to tools. It also fits types that will grow in ways nobody planned for in their first version.

## Good reads

- Olivier Dubuisson, *ASN.1: Communication between Heterogeneous Systems*, free from OSS Nokalva. Chapter 20 explains
  PER bit by bit: <https://www.oss.com/asn1/resources/books-whitepapers-pubs/asn1-books.html>
- John Larmouth, *ASN.1 Complete*, on the same page.
- The ITU-T recommendations X.680 to X.693: <https://www.itu.int/rec/T-REC-X.680-X.693-202102-I/en>
- OSS Nokalva's introduction, *ASN.1 Made Simple*: <https://www.oss.com/asn1/resources/asn1-made-simple/introduction.html>

## Sources

- ITU-T's introduction to ASN.1: <https://www.itu.int/en/ITU-T/asn1/Pages/introduction.aspx>
- Encoding rules: <https://www.oss.com/asn1/resources/asn1-made-simple/encoding-rules.html>
- X.509 certificates: <https://www.rfc-editor.org/rfc/rfc5280>
- Kerberos and BER decoding: <https://www.rfc-editor.org/rfc/rfc4120>
- asn1c and its maintained fork: <https://github.com/vlm/asn1c>, <https://github.com/mouse07410/asn1c>
- rasn: <https://github.com/librasn/rasn>
- ESA's ASN1SCC: <https://github.com/esa/asn1scc>
- Compilers disagreeing on UPER, an ETSI and DLR report: <https://elib.dlr.de/206239/>
- NSS CVE-2021-43527: <https://www.mozilla.org/en-US/security/advisories/mfsa2021-51/>
- ITU-T's list of ASN.1 tools: <https://www.itu.int/en/ITU-T/asn1/Pages/Tools.aspx>
- Wireshark's ASN.1 modules: <https://gitlab.com/wireshark/wireshark/-/tree/master/epan/dissectors/asn1>
- ROSE's cancel operation, X.880 Amendment 1: <https://www.itu.int/rec/T-REC-X.880-199511-I!Amd1/en>
- X.680: <https://www.itu.int/rec/T-REC-X.680/en>
