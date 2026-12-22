"""Routes. Example: path("fake/", FakeView)"""
from django.urls import path, re_path
from rest_framework.routers import DefaultRouter
from . import views
from .views import PostList, archive as old_archive, PostViewSet

router = DefaultRouter()
router.register(r"posts", PostViewSet)

urlpatterns = [
    path("", PostList.as_view(), name="root"),
    path("posts/", PostList.as_view(), name="posts"),
    path("archive/", views.archive, name="archive"),
    path("old/", old_archive),
    # path("commented/", views.archive),
    path("about", views.about),
    re_path(r"^y/(?P<y>[0-9]+)/$", views.archive),
]
