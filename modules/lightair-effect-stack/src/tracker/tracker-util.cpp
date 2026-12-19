#include "tracker-util.hpp"

#include <cstdarg>
#include <cstdio>

namespace beauty {

void tracker_log(const char *fmt, ...)
{
	char msg[512];
	va_list ap;
	va_start(ap, fmt);
	vsnprintf(msg, sizeof(msg), fmt, ap);
	va_end(ap);
	fprintf(stderr, "[effect-stack] %s\n", msg);
}

std::mutex &vision_segmentation_lock()
{
	static std::mutex m;
	return m;
}

} // namespace beauty
