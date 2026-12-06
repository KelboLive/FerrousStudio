#include "protocol.h"

namespace ffdecode {

bool parse_command(const std::string& line, Command& out) {
    (void)line;
    (void)out;
    // TODO(verify): real implementation needs a JSON library decision (see protocol.h). A
    // placeholder that always fails is more honest than a hand-rolled parser that silently
    // mis-parses a field name — this must not ship a guessed implementation.
    return false;
}

std::string serialize_reply(const Reply& reply) {
    (void)reply;
    // TODO(verify): same JSON-library decision as parse_command. Returning an empty string rather
    // than a plausible-looking but wrong line.
    return std::string();
}

}  // namespace ffdecode
