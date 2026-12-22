from blog.models import Post


class PostList:
    def get(self, request):
        return Post().save()


class PostViewSet:
    pass


def archive(request):
    return 1


def about(request):
    return 2
