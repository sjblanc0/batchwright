@0xd2d3adeaa360680d;

# Batchwright internal worker protocol.
# Transport: 4-byte big-endian payload length followed by one Cap'n Proto message.

const protocolVersion :UInt16 = 1;

struct Envelope {
  version @0 :UInt16;
  requestId @1 :UInt64;
  sequenceId @2 :UInt64;
  eventSeq @3 :UInt32;
  modelId @4 :Text;

  union {
    hello @5 :Hello;
    ready @6 :Ready;
    generate @7 :GenerateRequest;
    prefill @8 :PrefillRequest;
    decode @9 :DecodeRequest;
    cancel @10 :CancelRequest;
    shutdown @11 :Shutdown;
    token @12 :TokenEvent;
    finished @13 :FinishedEvent;
    cancelled @14 :CancelledEvent;
    error @15 :ErrorEvent;
    bye @16 :Bye;
    stepDone @17 :StepDone;
  }
}

struct Hello {
  modelPath @0 :Text;
  modelId @1 :Text;
  device @2 :Text;
  dtype @3 :Text;
  maxModelLen @4 :UInt32;
}

struct Ready {
  modelId @0 :Text;
  device @1 :Text;
  dtype @2 :Text;
  maxModelLen @3 :UInt32;
  vocabSize @4 :UInt32;
  hasEos @5 :Bool;
  eosTokenId @6 :Int32;
}

struct GenerateRequest {
  prompt @0 :Text;
  maxTokens @1 :UInt32;
  temperature @2 :Float32;
  topP @3 :Float32;
  hasSeed @4 :Bool;
  seed @5 :Int64;
}

struct PrefillRequest {
  prompt @0 :Text;
  maxTokens @1 :UInt32;
  temperature @2 :Float32;
  topP @3 :Float32;
  hasSeed @4 :Bool;
  seed @5 :Int64;
}

struct DecodeRequest {
  sequenceIds @0 :List(UInt64);
}

struct CancelRequest {
  sequenceId @0 :UInt64;
}

struct Shutdown {}

struct TokenEvent {
  tokenId @0 :Int32;
  text @1 :Text;
}

struct FinishedEvent {
  finishReason @0 :Text;
  promptTokens @1 :UInt32;
  completionTokens @2 :UInt32;
}

struct CancelledEvent {
  reason @0 :Text;
  promptTokens @1 :UInt32;
  completionTokens @2 :UInt32;
}

struct ErrorEvent {
  code @0 :Text;
  message @1 :Text;
  fatal @2 :Bool;
}

struct Bye {}

struct StepDone {}
