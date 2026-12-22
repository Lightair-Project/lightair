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

static std::mutex own_segmentation_lock;
static void (*app_segmentation_lock)() = nullptr;
static void (*app_segmentation_unlock)() = nullptr;

void VisionSegmentationLock::lock()
{
	if (app_segmentation_lock)
		app_segmentation_lock();
	else
		own_segmentation_lock.lock();
}

void VisionSegmentationLock::unlock()
{
	if (app_segmentation_unlock)
		app_segmentation_unlock();
	else
		own_segmentation_lock.unlock();
}

VisionSegmentationLock &vision_segmentation_lock()
{
	static VisionSegmentationLock l;
	return l;
}

} // namespace beauty

extern "C" void face_tracker_set_segmentation_lock(void (*lock)(void), void (*unlock)(void))
{
	beauty::app_segmentation_lock = lock;
	beauty::app_segmentation_unlock = unlock;
}
